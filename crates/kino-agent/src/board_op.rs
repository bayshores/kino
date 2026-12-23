//! `board` and `compose {from:"board"}`: the storyboard. A board edit checks every shot against
//! the library's files
//! and the installed fonts and saves it on the document (its rev goes up only on a real change);
//! compose from the board builds it in the main scene, one layer per shot.
//!
//! Craft defaults applied automatically on save/compose: shot `in` points slide off detected
//! source cuts to avoid flash cuts, dark clips (`luma < 55/255`) auto-apply `lift_dark`, omitted
//! text styling derives from the locked direction / open-foundry catalog and background contrast
//! inside title-safe margins, and trimmed music layers fade cleanly at the tail.

use std::cell::{Cell, OnceCell};
use std::collections::HashSet;

use kino_geom::paint::{hex_luminance, is_solid_paint, long_hex};
use kino_ops::{OperationContext, apply_operations};
use kino_schema::{Board, BoardInPoint, Document, LayerType};
use kino_store::MediaRecord;
use kino_text::FontRegistry;
use serde_json::{Map, Value, json};

use crate::numbers::round;
use crate::reach_ops::Reached;
use crate::refs::{RefKind, RefResolver, assign_codes, closest};

const NONE: &str = "none";
const WHOLE: &str = "whole";
const ONE_FRAME: f64 = 1.0 / 30.0;
const PACING: [&str; 3] = ["beat_cut", "phrase_flow", "free"];
const FOLLOW: [&str; 3] = ["steady", "track", "sweep"];
const SHOT_LAYERS: [&str; 7] = ["media", "in", "crop", "subject", "follow", "text", "sound"];
const MOVE_KINDS: [&str; 4] = ["type", "transition", "camera", "ui"];
/// The kind of a move of its own that is no lettering, join, camera or screen: a thing that
/// happens in the picture, drawn by a program.
const DRAWN: &str = "drawn";
const PLANNED_MOVES: [&str; 14] = [
    "carry",
    "frame",
    "drift",
    "build-in",
    "type-on",
    "stream",
    "focus-band",
    "ui-plane",
    "whip",
    "roll",
    "accent-hit",
    "light-sweep",
    "decode",
    "assemble",
];
const MAX_SHOTS: usize = 60;
const MAX_WHAT: usize = 40;
const MAX_WHY: usize = 100;
const MAX_OWN: usize = kino_schema::limits::BOARD_MAX_OWN;
const MAX_CALLS: usize = 6;
const MAX_CALL: usize = 100;
const MAX_OPEN: usize = 3;
const MAX_ITEM: usize = 120;
const MAX_ALTS: usize = 2;
const MAX_BOXES: usize = 4;
const MAX_TEXT: usize = 200;
const MAX_MORE: usize = 2;
/// Every layer the build makes is named board-<shot id>, so building again replaces those.
const BUILT_PREFIX: &str = "board-";
/// A camera push keeps this share of the crop at its end (a 1.11x push).
const PUSH_KEEP: f64 = 0.9;
/// A cue this close to the shot's cue is the shot's moment (3 frames at 30 fps).
const NEAR_CUE: f64 = 0.1;
/// A shot's entrance fade starts within this many seconds of its cue.
const ENTRANCE_NEAR: f64 = 0.1;
const NO_BOARD: &str = "There is no storyboard to build: save one first, edit {ops:[{op:\"board\", music, shots}]} (library guide storyboard).";

pub fn help() -> &'static str {
    "board {music, shots:[{cue, dur, pacing, media, in, crop, subject, follow, text, sound, move, why, speed?, lift?, drop?, alts?, id?}], calls?, open?}: the storyboard (undo and rev as any edit); each call replaces it. Shots in time order, no gaps: over the music layer, or the whole video when music is \"none\"; music may be an imported sound's src or id (kino adds its audio layer with a clean tail fade). Every layer given, \"none\" when empty: media (an imported video or picture, or a video layer), in (file seconds; auto-slid off detected source cuts to avoid flash cuts), speed (default 1: a shot uses dur x speed seconds of the file), lift (true, false, or a mean luma 1 to 255; auto-applied when clip luma is very dark), drop:true (the song's drop lands on this shot's cut), crop [x, y, w, h] (% of the source, the video's shape) or \"whole\", subject {what, box, eyes?} (% of the source), follow steady|track|sweep, text {text, family?, weight?, size?, y?, fill?, until?, more?} (size (px, or % of height when <= 15); y: center, % from the top; omitted fields derive from the locked direction / font catalog, subject placement, and background contrast inside safe margins; more:[{text, size, y, family?, weight?, fill?}]: up to 2 more texts), sound {media, what} and/or {keep:\"all\" | [from, to]}. move: {kind type|transition|camera|ui, name (a move, transition, recipe or preset; planned:true for a craft-plan move not built yet), ref \"<reference key>@<seconds>\"} (slow-push, push-in and zoom-in are read as push), {kind drawn|type|transition|camera|ui, own:\"<what happens, made of what>\"}: a move of your own (3 words to 200 characters), built as a GPU program (drawn: something that happens in the picture), or {none:\"<reason>\"}. pacing beat_cut|phrase_flow|free (may also be set once at top level as default for shots omitting it); why: one line; calls (up to 6), open: questions for the person (up to 3). A shot sent without id keeps the id of the shot it continues. look {mode:\"board\"} shows it. board {end: seconds} moves only the last shot's end; board {snap:\"beats\"} moves the cuts after the song's drop onto its measured beats (fit_music and detect_beats measure them); board {snap:\"rhythm\"} moves the cuts onto the rhythm-N marker cues. compose {from:\"board\"} builds it: one layer per shot named board-<id>, a camera push as a frame move, other moves as move ops."
}

fn r3(value: f64) -> f64 {
    round(value, 3)
}

/// Seconds as the receipts write them: at most two decimals.
fn sec(value: f64) -> String {
    let rounded = round(value, 2);
    if (rounded - rounded.round()).abs() < 1e-9 {
        format!("{}", rounded.round() as i64)
    } else {
        format!("{rounded}")
    }
}

fn num(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64)
}

fn is_none(value: Option<&Value>) -> bool {
    value.and_then(Value::as_str) == Some(NONE)
}

fn quoted(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

fn good_id(id: &str) -> bool {
    (1..=24).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// [x, y, w, h] in % of the source, or None.
fn subject_box(value: &Value) -> Option<[f64; 4]> {
    let items = value.as_array().filter(|a| a.len() == 4)?;
    let n: Vec<f64> = items.iter().map(Value::as_f64).collect::<Option<_>>()?;
    let [x, y, mut w, mut h] = [n[0], n[1], n[2], n[3]].map(|v| round(v, 1));
    if x < 0.0 || y < 0.0 || w <= 0.0 || h <= 0.0 || x + w > 100.05 || y + h > 100.05 {
        return None;
    }
    w = w.min(round(100.0 - x, 1));
    h = h.min(round(100.0 - y, 1));
    (w > 0.0 && h > 0.0).then_some([x, y, w, h])
}

fn bare(name: &str) -> String {
    let lower = name.to_lowercase();
    match lower.rfind('.') {
        Some(at)
            if (2..=5).contains(&(lower.len() - at - 1))
                && lower[at + 1..].chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            lower[..at].to_string()
        }
        _ => lower,
    }
}

fn source_of(record: &MediaRecord) -> String {
    record
        .src
        .clone()
        .unwrap_or_else(|| format!("/api/media/{}", record.id))
}

fn kind_of(record: &MediaRecord) -> &str {
    record
        .mime
        .as_deref()
        .unwrap_or("")
        .split('/')
        .next()
        .unwrap_or("")
}

fn extra_num(record: &MediaRecord, key: &str) -> f64 {
    record.extra.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

/// A file of the library as the board needs it.
struct File {
    src: String,
    id: String,
    kind: String,
    width: f64,
    height: f64,
    duration: f64,
    name: String,
}

/// Mean luma (0..255 scale) below which footage is considered very dark and auto-lifted.
const DARK_LUMA_255: f64 = 55.0;
/// Healthy mid-tone target luma when all shots in a scene are dark and no bright sibling exists.
const AUTO_LIFT_FALLBACK_TARGET: f64 = 88.0;
/// Seconds of margin to keep a shot's `in`/`out` cleanly away from a detected internal source cut.
const SOURCE_CUT_MARGIN: f64 = 0.08;
/// Window around a detected source cut where starting or ending produces a jarring flash cut.
const SOURCE_FLASH_WINDOW: f64 = 0.35;

/// Internal source cut timestamps from a `MediaRecord`'s saved `shots` scan (`[{start, end}]`).
fn source_cuts_of(record: &MediaRecord) -> Vec<f64> {
    let duration = extra_num(record, "duration");
    let Some(shots) = record.extra.get("shots").and_then(Value::as_array) else {
        return Vec::new();
    };
    if shots.len() <= 1 {
        return Vec::new();
    }
    let mut cuts: Vec<f64> = Vec::new();
    for shot in shots {
        if let Some(start) = shot.get("start").and_then(Value::as_f64)
            && start > 0.05
            && (duration <= 0.0 || start < duration - 0.05)
            && !cuts.iter().any(|c| (*c - start).abs() < 0.02)
        {
            cuts.push(start);
        }
    }
    cuts.sort_by(|a, b| a.total_cmp(b));
    cuts
}

/// Auto-slide a shot's `in` point off detected source cuts to avoid flash cuts at either end.
/// Returns `Some((new_in, avoided_cut))` when an adjustment clears a nearby cut cleanly.
fn slide_in_off_cuts(in_s: f64, play_dur: f64, file_dur: f64, cuts: &[f64]) -> Option<(f64, f64)> {
    if cuts.is_empty() || play_dur <= 0.0 {
        return None;
    }
    let fits = |candidate: f64| -> bool {
        candidate >= 0.0 && (file_dur <= 0.0 || candidate + play_dur <= file_dur + ONE_FRAME)
    };
    let touches_cut = |start: f64| -> bool {
        let end = start + play_dur;
        cuts.iter().any(|&cut| {
            (start >= cut - SOURCE_FLASH_WINDOW && start < cut + SOURCE_CUT_MARGIN - 1e-6)
                || (end > cut + 1e-6 && end <= cut + SOURCE_FLASH_WINDOW)
        })
    };
    // 1. Start sits in a flash zone right before or on an internal cut -> slide past the cut.
    for &cut in cuts {
        if in_s >= cut - SOURCE_FLASH_WINDOW && in_s < cut + SOURCE_CUT_MARGIN - 1e-6 {
            let forward = r3(cut + SOURCE_CUT_MARGIN);
            if fits(forward) && !touches_cut(forward) {
                return Some((forward, cut));
            }
            let backward = r3((cut - play_dur - SOURCE_CUT_MARGIN).max(0.0));
            if fits(backward) && (backward - in_s).abs() > 1e-3 && !touches_cut(backward) {
                return Some((backward, cut));
            }
            if fits(forward) {
                return Some((forward, cut));
            }
        }
    }
    // 2. End spills briefly past an internal cut (flash frame of the next source shot) -> slide back.
    let out_s = in_s + play_dur;
    for &cut in cuts {
        if out_s > cut + 1e-6 && out_s <= cut + SOURCE_FLASH_WINDOW {
            let backward = r3((cut - play_dur - SOURCE_CUT_MARGIN).max(0.0));
            if fits(backward) && (backward - in_s).abs() > 1e-3 && !touches_cut(backward) {
                return Some((backward, cut));
            }
        }
    }
    None
}

/// Mean luma on a 0..255 scale for a clip span from its saved `shots` scan or record metadata.
fn clip_luma_255(record: &MediaRecord, in_s: f64, out_s: f64) -> Option<f64> {
    let to_255 = |v: f64| if v <= 1.0 { v * 255.0 } else { v };
    if let Some(shots) = record.extra.get("shots").and_then(Value::as_array) {
        let overlapping: Vec<f64> = shots
            .iter()
            .filter_map(|s| {
                let luma = s.get("luma").and_then(Value::as_f64)?;
                let start = s.get("start").and_then(Value::as_f64).unwrap_or(0.0);
                let end = s.get("end").and_then(Value::as_f64).unwrap_or(f64::MAX);
                (end > in_s && start < out_s).then(|| to_255(luma))
            })
            .collect();
        if !overlapping.is_empty() {
            return Some(overlapping.iter().sum::<f64>() / overlapping.len() as f64);
        }
    }
    record
        .extra
        .get("meanLuma")
        .or_else(|| record.extra.get("luma"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(to_255)
}

fn scene_bg_hex(doc: &Document, scene_index: usize) -> Option<&str> {
    match &doc.scenes.get(scene_index)?.background {
        kino_schema::Paint::Solid(hex) => Some(hex.as_str()),
        _ => None,
    }
}

#[derive(Clone, Debug)]
struct TextDefaults {
    family: String,
    weight: u64,
    size_px: f64,
    y: f64,
    fill: String,
}

fn is_serif_family(family: &str) -> bool {
    let lower = family.to_ascii_lowercase();
    [
        "serif",
        "mazius",
        "ortica",
        "coconat",
        "sprat",
        "messapia",
        "halibut",
        "bodoni",
        "fraunces",
        "cormorant",
        "sneaky",
        "sinistre",
        "daubenton",
        "victorianna",
        "aujournuit",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

#[derive(Clone, Copy, Debug, Default)]
struct ShotTextContext<'a> {
    has_media: bool,
    subject: Option<&'a Value>,
    clip_luma: Option<f64>,
}

fn derive_text_defaults(
    doc: &Document,
    scene_index: usize,
    frame_height: f64,
    brief: Option<&Value>,
    fonts: &FontRegistry,
    shot: ShotTextContext<'_>,
) -> TextDefaults {
    let ShotTextContext {
        has_media,
        subject,
        clip_luma,
    } = shot;
    let style_display = brief.and_then(|b| b.pointer("/style/fonts/display"));
    let style_caption = brief.and_then(|b| b.pointer("/style/fonts/caption"));
    let clean_family = |v: Option<&Value>| -> Option<String> {
        v.and_then(|o| o.get("family").or(Some(o)))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with('<'))
            .map(String::from)
    };
    let brand_font = doc
        .brands
        .as_deref()
        .and_then(|b| b.first())
        .and_then(|b| b.fonts.as_deref())
        .and_then(|f| f.first());

    let installed_non_inter: Vec<String> = {
        let mut names = Vec::new();
        for face in fonts.entries() {
            if !face.family.eq_ignore_ascii_case("inter")
                && !names
                    .iter()
                    .any(|existing: &String| existing.eq_ignore_ascii_case(&face.family))
            {
                names.push(face.family);
            }
        }
        names
    };

    // 1. Family: locked direction -> brand -> installed non-Inter foundry/bundled face -> Montserrat.
    let family = clean_family(style_display)
        .or_else(|| clean_family(style_caption))
        .or_else(|| {
            brand_font
                .map(|f| f.family.trim())
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("inter"))
                .map(String::from)
        })
        .unwrap_or_else(|| {
            // Prefer any installed non-bundled (kept foundry) face first; otherwise choose between
            // bundled non-Inter faces (Noto Serif for editorial/serif/warm briefs, Montserrat else).
            if let Some(custom) = installed_non_inter.iter().find(|f| {
                !f.eq_ignore_ascii_case("montserrat") && !f.eq_ignore_ascii_case("noto serif")
            }) {
                return custom.clone();
            }
            let tone = brief
                .and_then(|b| b.pointer("/fields/look_sound/text"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let wants_serif = [
                "editorial",
                "serif",
                "paper",
                "warm",
                "story",
                "magazine",
                "film",
            ]
            .iter()
            .any(|kw| tone.contains(kw))
                || (tone.is_empty() && kino_blocks::project_seed(&doc.id) % 2 == 1);
            let preferred = if wants_serif {
                "Noto Serif"
            } else {
                "Montserrat"
            };
            installed_non_inter
                .iter()
                .find(|f| f.eq_ignore_ascii_case(preferred))
                .or_else(|| installed_non_inter.first())
                .cloned()
                .unwrap_or_else(|| preferred.to_string())
        });

    // 2. Weight: direction -> brand -> family-appropriate weight.
    let weight = style_display
        .and_then(|d| d.get("weight"))
        .and_then(Value::as_u64)
        .filter(|w| (100..=900).contains(w))
        .or_else(|| {
            brand_font
                .and_then(|f| f.weight)
                .map(u64::from)
                .filter(|w| (100..=900).contains(w))
        })
        .unwrap_or_else(|| {
            // Respect the available weights of the chosen family when installed in `fonts`.
            let target = if is_serif_family(&family) { 600 } else { 700 };
            let matching_weights: Vec<u64> = fonts
                .entries()
                .into_iter()
                .filter(|f| f.family.eq_ignore_ascii_case(&family))
                .map(|f| f.weight.round() as u64)
                .collect();
            if matching_weights.is_empty() || matching_weights.contains(&target) {
                target
            } else if matching_weights.contains(&700) {
                700
            } else if matching_weights.contains(&400) {
                400
            } else {
                matching_weights[0]
            }
        });

    // 3. Size: direction -> readable 5.5% of frame height (never below 3% on >=720p).
    let size_px = style_display
        .and_then(|d| d.get("size"))
        .and_then(Value::as_f64)
        .filter(|s| s.is_finite() && *s > 0.0)
        .map(|s| resolve_text_size(s, frame_height))
        .unwrap_or_else(|| (frame_height * 0.055).round());

    // 4. Y (% from top): direction -> subject-avoiding safe band on footage, centered on title cards.
    let y = style_display
        .and_then(|d| d.get("y"))
        .and_then(Value::as_f64)
        .filter(|y| y.is_finite() && (10.0..=90.0).contains(y))
        .unwrap_or_else(|| {
            if !has_media {
                return 50.0;
            }
            // Place text opposite the subject box / eye line so headlines never cover a face.
            if let Some(sub) = subject.filter(|s| s.is_object()) {
                let subject_y = sub.get("eyes").and_then(Value::as_f64).or_else(|| {
                    sub.get("boxes")
                        .and_then(Value::as_array)
                        .and_then(|list| list.first())
                        .and_then(subject_box)
                        .map(|[_, by, _, bh]| by + bh / 2.0)
                });
                if let Some(sy) = subject_y {
                    return if sy < 50.0 { 80.0 } else { 18.0 };
                }
            }
            78.0
        });

    // 5. Fill: direction -> brand -> auto-contrast against scene background or clip brightness.
    let fill = style_display
        .and_then(|d| d.get("fill"))
        .and_then(Value::as_str)
        .and_then(long_hex)
        .or_else(|| {
            brief
                .and_then(|b| b.pointer("/style/colors/text"))
                .and_then(Value::as_str)
                .and_then(long_hex)
        })
        .or_else(|| {
            doc.brands
                .as_deref()
                .and_then(|b| b.first())
                .and_then(|b| b.colors.as_ref())
                .and_then(|c| c.text.as_deref())
                .and_then(long_hex)
        })
        .unwrap_or_else(|| {
            if has_media {
                if clip_luma.is_some_and(|l| l > 184.0) {
                    "#141418".to_string()
                } else {
                    "#F5F3EE".to_string()
                }
            } else {
                let bg_light = scene_bg_hex(doc, scene_index)
                    .and_then(hex_luminance)
                    .is_some_and(|lum| lum > 0.42);
                if bg_light {
                    "#141418".to_string()
                } else {
                    "#F5F3EE".to_string()
                }
            }
        });

    TextDefaults {
        family,
        weight,
        size_px: round(size_px, 1),
        y: round(y.clamp(12.0, 88.0), 1),
        fill,
    }
}

/// What a board check reads: the library's files, the names of the document, the brief and fonts.
struct Ctx<'a> {
    records: &'a [MediaRecord],
    resolver: &'a RefResolver,
    fonts: &'a FontRegistry,
    brief: Option<&'a Value>,
    repo_root: Option<&'a std::path::Path>,
}

impl Ctx<'_> {
    /// The library's video, picture or sound found by a layer (its src), id, src or name.
    fn media(&self, doc: &Document, reference: &str, kinds: &[&str]) -> Result<File, Vec<String>> {
        let list: Vec<&MediaRecord> = self
            .records
            .iter()
            .filter(|r| ["video", "image", "audio"].contains(&kind_of(r)))
            .collect();
        let mut src = None;
        if !reference.starts_with("/api/media/")
            && let Ok(id) = self.resolver.resolve(reference, RefKind::Layer)
        {
            src = doc
                .scenes
                .iter()
                .flat_map(|s| &s.layers)
                .find(|l| {
                    l.id == id
                        && matches!(
                            l.layer_type,
                            LayerType::Video | LayerType::Image | LayerType::Audio
                        )
                })
                .map(|l| l.src.clone());
        }
        let name_of = |r: &MediaRecord| r.name.clone().unwrap_or_default();
        let found = match src {
            Some(src) => list.iter().find(|r| source_of(r) == src).copied(),
            None => list
                .iter()
                .find(|r| {
                    r.id == reference
                        || r.src.as_deref() == Some(reference)
                        || format!("/api/media/{}", r.id) == reference
                })
                .or_else(|| {
                    list.iter()
                        .find(|r| name_of(r).to_lowercase() == reference.to_lowercase())
                })
                .or_else(|| list.iter().find(|r| bare(&name_of(r)) == bare(reference)))
                .copied(),
        };
        match found {
            Some(r) if kinds.contains(&kind_of(r)) => Ok(File {
                src: source_of(r),
                id: r.id.clone(),
                kind: kind_of(r).to_string(),
                width: extra_num(r, "width"),
                height: extra_num(r, "height"),
                duration: extra_num(r, "duration"),
                name: r.name.clone().unwrap_or_else(|| r.id.clone()),
            }),
            _ => {
                let names: Vec<String> = list
                    .iter()
                    .filter(|r| kinds.contains(&kind_of(r)))
                    .map(|r| name_of(r))
                    .collect();
                Err(closest(reference, &names, 3))
            }
        }
    }

    /// A family kino has installed, in its open-foundry catalog, or locked in the brief's style
    /// bible, by its name or an alias.
    fn family(&self, family: &str) -> Result<String, Vec<String>> {
        let mut installed: Vec<String> = Vec::new();
        for face in self.fonts.entries() {
            for name in std::iter::once(face.family).chain(face.aliases) {
                if !installed.contains(&name) {
                    installed.push(name);
                }
            }
        }
        let key = family.trim().to_lowercase();
        if let Some(found) = installed
            .iter()
            .find(|name| name.trim().to_lowercase() == key)
        {
            return Ok(found.clone());
        }
        // Accept families from the locked direction / style bible or the open-foundry catalog.
        if let Some(brief) = self.brief {
            for ptr in ["/style/fonts/display/family", "/style/fonts/caption/family"] {
                if let Some(name) = brief
                    .pointer(ptr)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.starts_with('<'))
                    && name.to_lowercase() == key
                {
                    return Ok(name.to_string());
                }
            }
        }
        for foundry in crate::font_catalog::foundry(self.repo_root).iter() {
            if foundry.family.trim().to_lowercase() == key {
                return Ok(foundry.family.clone());
            }
        }
        Err(closest(family, &installed, 3))
    }

    fn media_record(&self, src: &str) -> Option<&MediaRecord> {
        self.records.iter().find(|r| source_of(r) == src)
    }
}

/// Every problem of a board, so one refusal names them all.
#[derive(Default)]
struct Problems(Vec<(String, Vec<String>)>);

impl Problems {
    fn add(&mut self, message: impl Into<String>) {
        self.0.push((message.into(), Vec::new()));
    }

    fn add_near(&mut self, message: impl Into<String>, near: Vec<String>) {
        self.0.push((message.into(), near));
    }

    fn refusal(&self) -> Option<String> {
        let (first, near) = self.0.first()?;
        let mut words = first.clone();
        if !near.is_empty() && !first.contains("did you mean") {
            let named: Vec<String> = near.iter().map(|n| format!("\"{n}\"")).collect();
            words.push_str(&format!(" Did you mean {}?", named.join(" or ")));
        }
        if self.0.len() > 1 {
            let rest: Vec<&str> = self.0[1..self.0.len().min(9)]
                .iter()
                .map(|(m, _)| m.as_str())
                .collect();
            words.push_str(&format!(" Also: {}", rest.join(" ")));
            if self.0.len() > 9 {
                words.push_str(&format!(" (+{} more)", self.0.len() - 9));
            }
        }
        Some(words)
    }
}

fn main_scene(doc: &Document) -> Option<usize> {
    doc.scenes.iter().position(|s| !s.is_component)
}

/// Updates saved board shot boundaries to follow `retime {snap:"song"}` cuts:
/// `moved` is each cut's `(from, to)` in the main scene's seconds.
pub(crate) fn follow_board_cuts(doc: &mut Document, scene_id: &str, moved: &[(f64, f64)]) {
    if moved.is_empty() || main_scene(doc).map(|i| doc.scenes[i].id.as_str()) != Some(scene_id) {
        return;
    }
    let Some(board) = doc.board.as_mut().filter(|b| !b.shots.is_empty()) else {
        return;
    };
    let near = |a: f64, b: f64| (a - b).abs() <= 0.002;
    let mut shots = board.shots.clone();
    let mut changed = false;
    for &(from, to) in moved {
        let by = to - from;
        for shot in &mut shots {
            if near(shot.cue, from) {
                shot.cue = r3(to);
                shot.dur = r3(shot.dur - by);
                if let BoardInPoint::Seconds(at) = shot.in_point {
                    let speed = shot.speed.filter(|s| *s > 0.0).unwrap_or(1.0);
                    shot.in_point = BoardInPoint::Seconds(r3(at + by * speed));
                }
                changed = true;
            } else if near(shot.cue + shot.dur, from) {
                shot.dur = r3(shot.dur + by);
                changed = true;
            }
        }
    }
    if changed {
        board.shots = shots;
        board.rev += 1;
    }
}

/// What the shots must cover: the music layer's play range, else
/// the whole main scene.
pub(crate) struct Span {
    pub start: f64,
    pub end: f64,
    pub music: Option<String>,
    length: f64,
}

pub(crate) fn board_span(doc: &Document, music: &str) -> Span {
    let Some(scene) = main_scene(doc).map(|i| &doc.scenes[i]) else {
        return Span {
            start: 0.0,
            end: 0.0,
            music: None,
            length: 0.0,
        };
    };
    let length = scene.duration;
    let layer = (music != NONE)
        .then(|| scene.layers.iter().find(|l| l.id == music))
        .flatten();
    if let Some(layer) = layer
        && let Some(range) = kino_anim::playback::media_playback_range(layer, length)
    {
        let name = if layer.name.is_empty() {
            layer.id.clone()
        } else {
            layer.name.clone()
        };
        return Span {
            start: r3(range.start),
            end: r3(range.end),
            music: Some(name),
            length,
        };
    }
    Span {
        start: 0.0,
        end: length,
        music: None,
        length,
    }
}

/// Whether the shots tile the span with no gap and no overlap.
fn board_coverage(shots: &[Value], span: &Span) -> Option<String> {
    let at = |shot: &Value| {
        (
            num(shot.get("cue")).unwrap_or(0.0),
            num(shot.get("dur")).unwrap_or(0.0),
        )
    };
    let place = if span.music.is_some() {
        "music"
    } else {
        "video"
    };
    for (index, shot) in shots.iter().enumerate() {
        let n = index + 1;
        let (cue, dur) = at(shot);
        if index == 0 && cue > span.start + ONE_FRAME {
            return Some(format!(
                "the shots start at {} s, after the {place} starts ({} s): start shot 1 at {} s.",
                sec(cue),
                sec(span.start),
                sec(span.start)
            ));
        }
        if index > 0 {
            let (last_cue, last_dur) = at(&shots[index - 1]);
            let last_end = last_cue + last_dur;
            if cue < last_cue {
                return Some(format!(
                    "shots are in time order: shot {n} starts at {} s, before shot {index} ({} s).",
                    sec(cue),
                    sec(last_cue)
                ));
            }
            if cue < last_end - ONE_FRAME {
                return Some(format!(
                    "shot {n} starts at {} s, inside shot {index} ({}-{} s): start it at {} s.",
                    sec(cue),
                    sec(last_cue),
                    sec(last_end),
                    sec(last_end)
                ));
            }
            if cue > last_end + ONE_FRAME {
                return Some(format!(
                    "the shots leave a gap in the {place} from {} to {} s (after shot {index}): make shot {index} longer or start shot {n} at {} s.",
                    sec(last_end),
                    sec(cue),
                    sec(last_end)
                ));
            }
        }
        if cue + dur > span.length + ONE_FRAME {
            return Some(format!(
                "shot {n} ends at {} s, after the video ends ({} s).",
                sec(cue + dur),
                sec(span.length)
            ));
        }
    }
    let (cue, dur) = at(shots.last()?);
    let last = cue + dur;
    (last < span.end - ONE_FRAME).then(|| {
        format!(
            "the shots end at {} s, before the {place} ends ({} s): make the last shot {} s longer.",
            sec(last),
            sec(span.end),
            sec(span.end - last)
        )
    })
}

/// The saved board's gap or overlap, if any, and the suggested end when only the last shot
/// is short (used by the storyboard stop).
pub(crate) fn coverage_now(doc: &Document) -> Option<(String, Option<f64>)> {
    let board = doc.board.as_ref()?;
    let shots: Vec<Value> = board
        .shots
        .iter()
        .map(|shot| json!({ "cue": shot.cue, "dur": shot.dur }))
        .collect();
    let span = board_span(doc, &board.music);
    let message = board_coverage(&shots, &span)?;
    let end = message
        .starts_with("the shots end at")
        .then(|| r3(span.end));
    Some((message, end))
}

/// The board as the document keeps it, checked and rounded by the schema.
fn kept_board(value: Value) -> Result<Board, String> {
    let mut holder = Map::new();
    holder.insert("board".into(), value);
    kino_schema::normalize_board_value(&mut holder)?;
    serde_json::from_value(holder.remove("board").unwrap_or(Value::Null))
        .map_err(|e| format!("the board could not be kept: {e}"))
}

fn saved_board(doc: &Document) -> Option<Value> {
    doc.board
        .as_ref()
        .and_then(|b| serde_json::to_value(b).ok())
}

fn shots_of(board: &Value) -> Vec<Value> {
    board
        .get("shots")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// Checks a compose {from} op and turns it into the board build (`translateFromBoard`).
pub fn prepare_build(op: &mut Map<String, Value>, doc: &Document) -> Result<(), String> {
    let from = op.get("from").cloned().unwrap_or(Value::Null);
    if from != json!("board") {
        return Err(format!(
            "from is \"board\" (the storyboard); {} is not something compose builds from.",
            quoted(&from)
        ));
    }
    let extra: Vec<&str> = op
        .keys()
        .map(String::as_str)
        .filter(|key| !["type", "from", "sceneId"].contains(key))
        .collect();
    if !extra.is_empty() {
        return Err(format!(
            "compose {{from:\"board\"}} takes no {}: the board holds the shots, text and music. Send {{op:\"compose\", from:\"board\"}}; change the board itself (edit board) to change them.",
            extra.join(", ")
        ));
    }
    if doc.board.as_ref().is_none_or(|b| b.shots.is_empty()) {
        return Err(NO_BOARD.into());
    }
    op.insert("type".into(), json!("board"));
    op.insert("fromBoard".into(), json!(true));
    op.remove("from");
    Ok(())
}

pub async fn apply(
    svc: &crate::AgentService,
    doc: &Document,
    op: &Value,
    fonts: Option<&FontRegistry>,
) -> Result<Reached, String> {
    let bundled;
    let fonts = match fonts {
        Some(f) => f,
        None => {
            bundled = FontRegistry::with_bundled();
            &bundled
        }
    };
    let records = svc.media().read_all_records().unwrap_or_default();
    let state = svc
        .agent_state()
        .read(&doc.id)
        .await
        .map_err(|e| e.to_string())?;
    if op.get("fromBoard").and_then(Value::as_bool) == Some(true) {
        return Box::pin(build(
            svc,
            doc,
            &records,
            &state.codes,
            fonts,
            state.brief.as_ref(),
        ))
        .await;
    }
    let codes = assign_codes(&state.codes, doc, &Default::default());
    let resolver = RefResolver::new(doc, &codes);
    let ctx = Ctx {
        records: &records,
        resolver: &resolver,
        fonts,
        brief: state.brief.as_ref(),
        repo_root: svc.config().repo_root.as_deref(),
    };
    let mut next = doc.clone();
    let mut notes = Vec::new();
    let keys = [
        "type", "sceneId", "music", "shots", "pacing", "calls", "open", "snap", "end",
    ];
    if let Some(key) = op
        .as_object()
        .and_then(|o| o.keys().find(|k| !keys.contains(&k.as_str())))
    {
        return Err(format!(
            "board has no field \"{key}\"; it takes music, shots, pacing, calls, open, snap or end."
        ));
    }
    if let Some(snap) = op.get("snap") {
        let media_root = svc.media().media_path("");
        // The median shot of each saved reference measured with its cut times sets the beats a shot.
        let data_dir = &svc.config().data_dir;
        let ref_medians: Vec<f64> = crate::references::saved_refs(&state)
            .saved
            .iter()
            .filter_map(|id| crate::references::read_record(data_dir, id))
            .filter_map(|record| {
                crate::board_beats::ref_median(record.cuts.as_deref()?, record.duration)
            })
            .collect();
        let read = Snapping {
            media_root: &media_root,
            ref_medians: &ref_medians,
        };
        snap_board(&mut next, op, snap, &ctx, &read, &mut notes)?;
    } else if op.get("end").is_some() {
        end_board(&mut next, op, &ctx, &mut notes)?;
    } else {
        save_board(&mut next, op, &ctx, &mut notes)?;
    }
    Ok(Reached {
        document: next,
        notes,
    })
}

fn without(op: &Value, key: &str) -> Value {
    let mut whole = op.clone();
    if let Some(map) = whole.as_object_mut() {
        map.remove(key);
    }
    whole
}

/// A scene nothing is built in yet (empty, or only sound) takes the length of a longer board.
fn grow_unbuilt(doc: &mut Document, end: f64, notes: &mut Vec<String>) {
    let Some(scene) = main_scene(doc).map(|i| &mut doc.scenes[i]) else {
        return;
    };
    let end = r3(end.min(kino_schema::MAX_TIME));
    let unbuilt = scene
        .layers
        .iter()
        .all(|l| l.layer_type == LayerType::Audio);
    if unbuilt && end > scene.duration + ONE_FRAME {
        notes.push(format!(
            "the scene is now {} s long, like the board (it was {} s)",
            sec(end),
            sec(scene.duration)
        ));
        scene.duration = end;
    }
}

/// When the shots end by the times they give: a shot without `cue` follows the one before.
fn given_end(shots: &[Value]) -> f64 {
    let mut cursor = 0.0;
    let mut end = 0.0_f64;
    for shot in shots {
        cursor = num(shot.get("cue")).unwrap_or(cursor) + num(shot.get("dur")).unwrap_or(0.0);
        end = end.max(cursor);
    }
    end
}

/// board {end: seconds}: the saved board's last shot ends there; every other shot stays.
fn end_board(
    doc: &mut Document,
    op: &Value,
    ctx: &Ctx<'_>,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    let end = num(op.get("end"))
        .filter(|e| *e > 0.0)
        .ok_or("end is the second the last shot ends at, a number above 0.")?;
    if op.get("shots").is_some() {
        save_board(doc, &without(op, "end"), ctx, notes)?;
    }
    grow_unbuilt(doc, end, notes);
    let old = saved_board(doc).ok_or(
        "There is no storyboard to end: save one first, edit {ops:[{op:\"board\", music, shots}]}.",
    )?;
    let mut shots = shots_of(&old);
    let last = shots.last_mut().ok_or("There is no storyboard to end.")?;
    let cue = num(last.get("cue")).unwrap_or(0.0);
    let was = num(last.get("dur")).unwrap_or(0.0);
    let dur = r3(end - cue);
    if dur <= ONE_FRAME {
        return Err(format!(
            "end {} s is not after the last shot's start ({} s).",
            sec(end),
            sec(cue)
        ));
    }
    let rev = old["rev"].as_u64().unwrap_or(1);
    if (was - dur).abs() < 1e-6 {
        notes.push(format!(
            "board r{rev}: no change (the last shot already ends at {} s)",
            sec(end)
        ));
        return Ok(());
    }
    last["dur"] = json!(dur);
    let count = shots.len();
    commit_cuts(doc, old, shots)?;
    let rev = doc.board.as_ref().map_or(rev, |b| b.rev);
    notes.push(format!(
        "board r{rev}: last shot ({count}) now ends at {} s (was {} s), nothing else changed",
        sec(end),
        sec(cue + was)
    ));
    Ok(())
}

/// The board with new cut times only: still covering its span, rev raised.
fn commit_cuts(doc: &mut Document, mut old: Value, shots: Vec<Value>) -> Result<(), String> {
    let music = old["music"].as_str().unwrap_or(NONE).to_string();
    if let Some(gap) = board_coverage(&shots, &board_span(doc, &music)) {
        return Err(gap);
    }
    let rev = old["rev"].as_u64().unwrap_or(0) + 1;
    old["shots"] = Value::Array(shots);
    old["rev"] = json!(rev);
    doc.board = Some(kept_board(old)?);
    Ok(())
}

/// Whether a shot can last `dur` without running past the end of its clip file (a shorter shot
/// always fits).
fn fits_file(doc: &Document, ctx: &Ctx<'_>, shot: &Value, dur: f64) -> bool {
    let Some(media) = shot["media"].as_str().filter(|m| *m != NONE) else {
        return true;
    };
    let (Some(start), Some(was)) = (shot["in"].as_f64(), shot["dur"].as_f64()) else {
        return true;
    };
    if dur <= was {
        return true;
    }
    let speed = shot["speed"].as_f64().unwrap_or(1.0);
    match ctx.media(doc, media, &["video"]) {
        Ok(file) => !(file.duration > 0.0 && start + dur * speed > file.duration + ONE_FRAME),
        Err(_) => true,
    }
}

/// What board {snap:"beats"} reads besides the document: the media folder (the song's saved
/// shape and beats) and the median shot of each measured reference the project saved.
struct Snapping<'a> {
    media_root: &'a std::path::Path,
    ref_medians: &'a [f64],
}

/// board {snap}: "beats" moves the cuts after the song's drop onto its measured beats
/// (`snapBoard`), "rhythm" moves them onto the rhythm-N marker cues (`cutsOnMarks`).
fn snap_board(
    doc: &mut Document,
    op: &Value,
    snap: &Value,
    ctx: &Ctx<'_>,
    read: &Snapping<'_>,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    // true and "beat" are the words an agent guesses first: they mean the same as "beats".
    let beats = snap == &json!(true) || snap == &json!("beat") || snap == &json!("beats");
    if !beats && snap != &json!("rhythm") {
        return Err("snap is \"beats\" or \"rhythm\": board {snap:\"beats\"} moves the cuts after the song's turn onto its measured beats; board {snap:\"rhythm\"} moves them onto the rhythm-N marker cues.".into());
    }
    if op.get("shots").is_some() {
        save_board(doc, &without(op, "snap"), ctx, notes)?;
    }
    let old = saved_board(doc).ok_or("There is no storyboard to snap: save one first, edit {ops:[{op:\"board\", music, shots}]}.")?;
    let rev = old["rev"].as_u64().unwrap_or(1);
    if beats {
        return snap_beats(doc, old, ctx, read, notes);
    }
    let cues = serde_json::to_value(&doc.cues).unwrap_or(Value::Null);
    let mut marks: Vec<f64> = cues
        .as_array()
        .into_iter()
        .flatten()
        .filter(|cue| {
            cue["kind"].as_str().unwrap_or("marker") == "marker"
                && cue["name"]
                    .as_str()
                    .and_then(|n| n.strip_prefix("rhythm-"))
                    .is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))
        })
        .filter_map(|cue| cue["time"].as_f64())
        .collect();
    if marks.is_empty() {
        notes.push(format!("board r{rev}: no change (no rhythm-N marks: edit {{ops:[{{op:\"borrow_rhythm\", ref:\"yt:<id>\"}}]}} lends them)"));
        return Ok(());
    }
    marks.sort_by(f64::total_cmp);
    let mut shots = shots_of(&old);
    let fits = |shot: &Value, dur: f64| fits_file(doc, ctx, shot, dur);
    let gap = ONE_FRAME * 3.0;
    let (mut moved, mut kept) = (Vec::<(f64, f64)>::new(), 0usize);
    let mut last_mark: isize = -1;
    for index in 1..shots.len() {
        let cut = shots[index]["cue"].as_f64().unwrap_or(0.0);
        let dur = shots[index]["dur"].as_f64().unwrap_or(0.0);
        let before = shots[index - 1]["cue"].as_f64().unwrap_or(0.0);
        let (low, high) = (before + gap, cut + dur - gap);
        let mut best: isize = -1;
        for (k, time) in marks.iter().enumerate().skip((last_mark + 1) as usize) {
            if *time <= low || *time >= high {
                continue;
            }
            if best < 0 || (time - cut).abs() < (marks[best as usize] - cut).abs() {
                best = k as isize;
            }
        }
        if best < 0 || (marks[best as usize] - cut).abs() < 1e-4 {
            if best >= 0 {
                last_mark = best;
            }
            continue;
        }
        let to = r3(marks[best as usize]);
        let end = cut + dur;
        if !fits(&shots[index - 1], to - before) || !fits(&shots[index], end - to) {
            kept += 1;
            continue;
        }
        shots[index - 1]["dur"] = json!(r3(to - before));
        shots[index]["cue"] = json!(to);
        shots[index]["dur"] = json!(r3(end - to));
        moved.push((cut, to));
        last_mark = best;
    }
    if moved.is_empty() {
        let past = if kept > 0 {
            format!("; {kept} would run a shot past its clip file")
        } else {
            String::new()
        };
        notes.push(format!(
            "board r{rev}: no change (no rhythm mark between its neighbors for any cut{past})"
        ));
        return Ok(());
    }
    let lengths: Vec<String> = shots
        .iter()
        .map(|s| sec(s["dur"].as_f64().unwrap_or(0.0)))
        .collect();
    let count = shots.len();
    commit_cuts(doc, old, shots)?;
    let rev = doc.board.as_ref().map_or(rev, |b| b.rev);
    notes.push(format!("board r{rev}: {count} shots, cut times only"));
    let most = moved
        .iter()
        .map(|(from, to)| (to - from).abs())
        .fold(0.0, f64::max);
    let listed: Vec<String> = moved
        .iter()
        .take(12)
        .map(|(from, to)| format!("{}->{}", sec(*from), sec(*to)))
        .collect();
    notes.push(format!(
        "snap rhythm: {} of {} cuts moved onto the {} rhythm marks (most {} s): {}{} · shot lengths now {}{}",
        moved.len(),
        count - 1,
        marks.len(),
        sec(most),
        listed.join(", "),
        if moved.len() > 12 { ", ..." } else { "" },
        lengths.join(" "),
        if kept > 0 {
            format!(" · {kept} stayed (a shot would run past its clip file)")
        } else {
            String::new()
        }
    ));
    Ok(())
}

/// board {snap:"beats"} (`snapBoard`): the saved board's cuts after the song's drop move onto the
/// measured beat times (`crate::board_beats`), then the board is saved with the new cut times.
fn snap_beats(
    doc: &mut Document,
    old: Value,
    ctx: &Ctx<'_>,
    read: &Snapping<'_>,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    let rev = old["rev"].as_u64().unwrap_or(1);
    let music = old["music"].as_str().unwrap_or(NONE).to_string();
    let span = board_span(doc, &music);
    let scene = main_scene(doc).map(|i| &doc.scenes[i]);
    // The music layer's file, read once for its saved song shape and once for its beats.
    let file = scene
        .and_then(|s| s.layers.iter().find(|l| l.id == music))
        .and_then(|l| kino_store::parse_media_source(&l.src))
        .filter(|src| kino_store::is_valid_media_id(&src.id))
        .map(|src| read.media_root.join(&src.id));
    let shape = file
        .as_deref()
        .and_then(crate::timeline_ops::saved_song_shape);
    let analysis = file
        .as_deref()
        .and_then(|path| crate::timeline_ops::sidecar(path, ".beats"));
    let facts = scene.map_or(crate::board_beats::BeatFacts::default(), |s| {
        crate::board_beats::beat_facts(
            s,
            &music,
            shape.as_ref(),
            analysis.as_ref(),
            span.start,
            span.end,
            read.ref_medians,
        )
    });
    let Some((turn, kind)) = facts.turn.clone().filter(|_| !facts.times.is_empty()) else {
        let why = if facts.turn.is_none() {
            "the music has no measured drop inside the board; fit_music measures its sections"
        } else {
            "the music has no measured beats; detect_beats measures them"
        };
        notes.push(format!("board r{rev}: no change ({why})"));
        return Ok(());
    };
    let shots = shots_of(&old);
    let snapped = crate::board_beats::cuts_on_beats(&shots, turn, &facts.times, |shot, dur| {
        fits_file(doc, ctx, shot, dur)
    });
    if snapped.moved.is_empty() {
        let why = if snapped.kept.is_empty() {
            format!(
                "its cuts after {} s are on the beat times already",
                sec(turn)
            )
        } else {
            let listed: Vec<String> = snapped
                .kept
                .iter()
                .map(|(at, to)| format!("{} s, beat {} s", sec(*at), sec(*to)))
                .collect();
            format!(
                "a shot would run past the end of its clip file: {}",
                listed.join(", ")
            )
        };
        notes.push(format!("board r{rev}: no change ({why})"));
        return Ok(());
    }
    let count = snapped.shots.len();
    commit_cuts(doc, old, snapped.shots)?;
    let rev = doc.board.as_ref().map_or(rev, |b| b.rev);
    notes.push(format!("board r{rev}: {count} shots, cut times only"));
    let most = snapped
        .moved
        .iter()
        .map(|(from, to)| (to - from).abs())
        .fold(0.0, f64::max);
    let listed: Vec<String> = snapped
        .moved
        .iter()
        .map(|(from, to)| format!("{}->{}", sec(*from), sec(*to)))
        .collect();
    let stayed = if snapped.kept.is_empty() {
        String::new()
    } else {
        let listed: Vec<String> = snapped
            .kept
            .iter()
            .map(|(at, to)| format!("{} s (the beat at {} s)", sec(*at), sec(*to)))
            .collect();
        format!(
            " · {} cut{} stayed because a shot would run past the end of its clip file: {}",
            snapped.kept.len(),
            if snapped.kept.len() == 1 { "" } else { "s" },
            listed.join(", ")
        )
    };
    let every = facts.beats;
    notes.push(format!(
        "snap: {} cut{} after the {kind} at {} s moved onto the beat (every {}; most {} s): {}{stayed}",
        snapped.moved.len(),
        if snapped.moved.len() == 1 { "" } else { "s" },
        sec(turn),
        if every == 1 {
            "beat".to_string()
        } else {
            format!("{every} beats")
        },
        sec(most),
        listed.join(", ")
    ));
    Ok(())
}

/// The audio layer of board {music:"<imported sound>"}: the main scene's own layer of that file,
/// else a new one from 0 s, as long as the shots (or the scene) and at most the file.
fn song_layer(
    doc: &mut Document,
    scene_index: usize,
    file: &File,
    shots_end: Option<f64>,
    notes: &mut Vec<String>,
) -> String {
    let scene = &mut doc.scenes[scene_index];
    if let Some(placed) = scene
        .layers
        .iter()
        .find(|l| l.layer_type == LayerType::Audio && l.src == file.src)
    {
        return placed.id.clone();
    }
    let file_length = (file.duration > 0.0).then_some(file.duration);
    let wanted = shots_end.unwrap_or(scene.duration);
    let length = r3(wanted
        .min(file_length.unwrap_or(wanted))
        .min(kino_schema::MAX_TIME));
    let mut id = format!("{}-song", scene.id);
    let mut count = 2;
    while scene.layers.iter().any(|l| l.id == id) {
        id = format!("{}-song-{count}", scene.id);
        count += 1;
    }
    let name = bare(&file.name);
    let name = if file.name.len() > name.len() {
        file.name[..name.len()].to_string()
    } else {
        file.name.clone()
    };
    let name: String = name.chars().take(80).collect();
    let name = if name.is_empty() { "song".into() } else { name };
    let mut layer = kino_schema::create_layer_with_id(LayerType::Audio, id.clone());
    layer.name = name.clone();
    layer.src = file.src.clone();
    if let Some(full) = file_length {
        layer.media_source_duration = full;
    }
    layer.media_duration = length;
    layer.volume = 0.8;
    // Prevent abrupt music-tail cut on the very first build when the song is trimmed shorter than
    // the source file.
    let faded_tail = file_length.is_none_or(|full| length < full - 0.1) && length >= 1.0;
    if faded_tail {
        let fade_dur = r3((length * 0.12).clamp(0.4, 1.2).min(length * 0.5));
        let fade_start = r3((length - fade_dur).max(0.0));
        if let Ok(anim) = serde_json::from_value::<kino_schema::Animation>(json!({
            "id": format!("{id}.tail-fade"),
            "name": "Tail Fade",
            "kind": "custom",
            "start": fade_start,
            "duration": fade_dur,
            "from": { "volume": 0.8 },
            "to": { "volume": 0.0 },
            "easing": "easeOutQuad"
        })) {
            layer.animations.push(anim);
        }
    }
    scene.layers.push(layer);
    let grown = length > scene.duration + 1e-6;
    if grown {
        scene.duration = length;
    }
    notes.push(format!(
        "board music: added {name} as an audio layer, 0-{} s{}{}",
        sec(length),
        if faded_tail { ", tail fade" } else { "" },
        if grown {
            format!("; the scene grew to {} s to hold it", sec(length))
        } else {
            String::new()
        }
    ));
    id
}

/// music: "none", an audio layer that plays in the main scene, or an imported sound (its src,
/// id or whole file name) that becomes the main scene's audio layer.
fn board_music(
    doc: &mut Document,
    scene_index: usize,
    value: Option<&Value>,
    shots_end: Option<f64>,
    ctx: &Ctx<'_>,
    p: &mut Problems,
    notes: &mut Vec<String>,
) -> String {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        p.add(
            "the board has no music: name the music layer, or say \"none\" if there is no music.",
        );
        return NONE.into();
    };
    if value == &json!(NONE) {
        return NONE.into();
    }
    let rule = "music is an audio layer's name or code, an imported sound's src or id, or \"none\"";
    let mut near = Vec::new();
    let mut id = None;
    if let Some(text) = value.as_str() {
        match ctx.resolver.resolve(text, RefKind::Layer) {
            Ok(found) => id = Some(found),
            Err(error) => near = error.suggestions,
        }
        let is_layer = id.as_ref().is_some_and(|found| {
            doc.scenes
                .iter()
                .flat_map(|s| &s.layers)
                .any(|l| &l.id == found)
        });
        if !is_layer {
            id = None;
            if let Ok(file) = ctx.media(doc, text, &["audio"]) {
                let named = !text.starts_with("/api/media/")
                    && file.id != text
                    && file.name.to_lowercase() == text.trim().to_lowercase();
                let exact = [
                    file.src.clone(),
                    file.id.clone(),
                    format!("/api/media/{}", file.id),
                ]
                .iter()
                .any(|s| s == text);
                if exact || named {
                    id = Some(song_layer(doc, scene_index, &file, shots_end, notes));
                    if named {
                        notes.push(format!(
                            "board music \"{text}\" -> the imported sound {} ({})",
                            file.name, file.src
                        ));
                    }
                }
            }
        }
    }
    let layer = id.and_then(|found| {
        doc.scenes
            .iter()
            .flat_map(|s| &s.layers)
            .find(|l| l.id == found)
    });
    let Some(layer) = layer else {
        p.add_near(
            format!(
                "{rule}; there is no layer or imported sound {}.",
                quoted(value)
            ),
            near,
        );
        return NONE.into();
    };
    let name = if layer.name.is_empty() {
        layer.id.clone()
    } else {
        layer.name.clone()
    };
    if layer.layer_type != LayerType::Audio {
        let kind = serde_json::to_value(layer.layer_type)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        let article = if kind.starts_with(['a', 'e', 'i', 'o', 'u']) {
            "an"
        } else {
            "a"
        };
        p.add(format!("{rule}; {name} is {article} {kind} layer."));
        return NONE.into();
    }
    let scene = &doc.scenes[scene_index];
    let plays = scene.layers.iter().any(|l| l.id == layer.id)
        && kino_anim::playback::media_playback_range(layer, scene.duration).is_some();
    if !plays {
        p.add(format!("music layer {name} does not play in the video."));
    }
    layer.id.clone()
}

fn board_list(
    value: Option<&Value>,
    rule: &str,
    count: usize,
    limit: usize,
    name: &str,
    p: &mut Problems,
) -> Vec<String> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Vec::new();
    };
    let items = value.as_array().filter(|items| {
        items.len() <= count
            && items
                .iter()
                .all(|e| e.as_str().is_some_and(|s| !s.trim().is_empty()))
    });
    let Some(items) = items else {
        let sent = value.as_array().map_or(0, Vec::len);
        if sent > count {
            p.add(format!("{rule} You sent {sent}."));
        } else {
            p.add(rule);
        }
        return Vec::new();
    };
    let texts: Vec<String> = items
        .iter()
        .map(|e| e.as_str().unwrap_or("").trim().to_string())
        .collect();
    let mut long = false;
    for (index, text) in texts.iter().enumerate() {
        if text.chars().count() > limit {
            long = true;
            p.add(format!(
                "{name}[{index}] is {} characters, limit {limit}.",
                text.chars().count()
            ));
        }
    }
    if long { Vec::new() } else { texts }
}

fn board_why(value: Option<&Value>, place: &str, p: &mut Problems) -> String {
    let Some(text) = value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
    else {
        p.add(format!("{place} has no why: one line on why this shot."));
        return String::new();
    };
    let length = text.chars().count();
    if length > MAX_WHY {
        p.add(format!(
            "{place} why is {length} characters, limit {MAX_WHY}: one line."
        ));
    }
    text.to_string()
}

/// media, in, crop and subject of a shot (or of an option, where `partial` holds what it gave).
fn board_footage(
    doc: &Document,
    shot: &Map<String, Value>,
    place: &str,
    partial: Option<&Map<String, Value>>,
    frame: (f64, f64),
    ctx: &Ctx<'_>,
    p: &mut Problems,
) -> (Map<String, Value>, Option<File>) {
    let mut fields = Map::new();
    let mut keep = |key: &str, value: Value| {
        if partial.is_none_or(|given| given.contains_key(key)) {
            fields.insert(key.into(), value);
        }
    };
    let mut file = None;
    let media = shot.get("media");
    if is_none(media) {
        keep("media", json!(NONE));
    } else if let Some(text) = media
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        match ctx.media(doc, text, &["video", "image"]) {
            Ok(found) => {
                keep("media", json!(found.src));
                file = Some(found);
            }
            Err(near) => p.add_near(
                format!(
                    "{place} media {} is not an imported video or picture (library {{topic:\"media\"}} lists them).",
                    quoted(media.unwrap_or(&Value::Null))
                ),
                near,
            ),
        }
    } else {
        p.add(format!(
            "{place} media is an imported video or picture, a video layer, or \"none\"."
        ));
    }
    let start = shot.get("in");
    if is_none(start) {
        keep("in", json!(NONE));
    } else if let Some(at) = num(start).filter(|v| *v >= 0.0) {
        keep("in", json!(r3(at)));
    } else {
        p.add(format!(
            "{place} in is the file second the shot starts at, or \"none\"."
        ));
    }
    let crop = shot.get("crop").cloned().unwrap_or(Value::Null);
    if crop == json!(NONE) || crop == json!(WHOLE) {
        keep("crop", crop);
    } else if let Some(box_) = subject_box(&crop) {
        keep("crop", json!(box_));
        if let Some(f) = file.as_ref().filter(|f| f.width > 0.0 && f.height > 0.0) {
            let shape = (box_[2] * f.width) / (box_[3] * f.height);
            let wanted = frame.0 / frame.1;
            if (shape / wanted - 1.0).abs() > 0.02 {
                let width = round((box_[3] * f.height * wanted) / f.width, 1);
                let shown: Vec<String> = box_.iter().map(|v| v.to_string()).collect();
                p.add(format!(
                    "{place} crop [{}] is {:.2} wide per 1 tall on the source; the video is {}x{} ({wanted:.2}): with h {}, w is {width} (or crop \"whole\" when the source is shown whole).",
                    shown.join(", "),
                    shape,
                    frame.0,
                    frame.1,
                    box_[3]
                ));
            }
        }
    } else {
        p.add(format!(
            "{place} crop is [x, y, w, h] in % of the source: each from 0 to 100, w and h above 0, x + w and y + h at most 100."
        ));
    }
    let subject = shot.get("subject");
    if is_none(subject) {
        keep("subject", json!(NONE));
    } else {
        let rule = format!(
            "{place} subject is \"none\" or {{what (up to {MAX_WHAT} characters), box [x, y, w, h] (% of the source; boxes for up to {MAX_BOXES}), eyes? (the eye line's y %)}}"
        );
        let mut bad = false;
        let mut flag = |message: String| {
            bad = true;
            p.add(message);
        };
        let mut kept_subject = None;
        match subject.and_then(Value::as_object) {
            None => flag(format!("{rule}.")),
            Some(given) => {
                let extra: Vec<&str> = given
                    .keys()
                    .map(String::as_str)
                    .filter(|k| !["what", "box", "boxes", "eyes"].contains(k))
                    .collect();
                if !extra.is_empty() {
                    flag(format!("{rule}; it has {}.", extra.join(", ")));
                }
                let what = given
                    .get("what")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if what.is_empty() {
                    flag(format!(
                        "{place} subject.what is 1 to {MAX_WHAT} characters: what the subject is."
                    ));
                } else if what.chars().count() > MAX_WHAT {
                    flag(format!(
                        "{place} subject.what is {} characters, limit {MAX_WHAT}.",
                        what.chars().count()
                    ));
                }
                let boxes: Vec<Value> = match (given.get("boxes"), given.get("box")) {
                    (Some(Value::Array(list)), _) => list.clone(),
                    (None, Some(one)) => vec![one.clone()],
                    _ => Vec::new(),
                };
                let checked: Vec<Option<[f64; 4]>> = boxes.iter().map(subject_box).collect();
                if checked.is_empty()
                    || checked.len() > MAX_BOXES
                    || checked.iter().any(Option::is_none)
                {
                    flag(format!(
                        "{place} subject.box is [x, y, w, h] in % of the source (each 0 to 100, x + w and y + h at most 100); boxes for up to {MAX_BOXES}."
                    ));
                }
                let eyes = given.get("eyes");
                if eyes.is_some() && !num(eyes).is_some_and(|e| (0.0..=100.0).contains(&e)) {
                    flag(format!(
                        "{place} subject.eyes is the eye line's y, 0 to 100 %."
                    ));
                }
                let mut value = json!({ "what": what, "boxes": checked.into_iter().flatten().collect::<Vec<_>>() });
                if let Some(e) = num(eyes) {
                    value["eyes"] = json!(round(e, 1));
                }
                kept_subject = Some(value);
            }
        }
        if !bad && let Some(value) = kept_subject {
            keep("subject", value);
        }
    }
    (fields, file)
}

/// Convert percent-of-frame-height text sizes (0 < size <= 15) to pixels on scenes >= 360px tall,
/// and clamp tiny literal pixel sizes (> 15) up to 3% of frame height on >= 720p scenes.
fn resolve_text_size(size: f64, frame_height: f64) -> f64 {
    if size.is_finite() && size > 0.0 && size <= 15.0 && frame_height >= 360.0 {
        (size / 100.0) * frame_height
    } else if size.is_finite() && size > 15.0 && frame_height >= 720.0 {
        size.max((frame_height * 0.03).round())
    } else {
        size
    }
}

/// text.more: the shot's other texts; family, weight and fill left out are the first text's.
fn board_more(
    value: &Value,
    first: &Map<String, Value>,
    frame_height: f64,
    place: &str,
    ctx: &Ctx<'_>,
    p: &mut Problems,
) -> Option<Value> {
    let keys = ["text", "family", "weight", "size", "y", "fill"];
    let ok = |line: &Value| {
        let Some(line) = line.as_object() else {
            return false;
        };
        let text = line.get("text").and_then(Value::as_str).map(str::trim);
        line.keys().all(|k| keys.contains(&k.as_str()))
            && text.is_some_and(|t| !t.is_empty() && t.chars().count() <= MAX_TEXT)
            && num(line.get("size")).is_some_and(|s| s > 0.0 && s <= 2000.0)
            && num(line.get("y")).is_some_and(|y| (0.0..=100.0).contains(&y))
            && line.get("weight").is_none_or(|w| {
                w.as_f64()
                    .is_some_and(|w| w.fract() == 0.0 && (100.0..=900.0).contains(&w))
            })
            && line
                .get("fill")
                .is_none_or(|f| f.as_str().is_some_and(is_solid_paint))
            && line
                .get("family")
                .is_none_or(|f| f.as_str().is_some_and(|f| !f.trim().is_empty()))
    };
    let lines = value
        .as_array()
        .filter(|l| !l.is_empty() && l.len() <= MAX_MORE && l.iter().all(ok));
    let Some(lines) = lines else {
        // Too long is said with its length; the form is said for everything else.
        let sent = value.as_array().map(Vec::as_slice).unwrap_or_default();
        let long: Vec<String> = sent
            .iter()
            .enumerate()
            .filter_map(|(i, line)| {
                let length = line["text"].as_str()?.trim().chars().count();
                (length > MAX_TEXT).then(|| {
                    format!("{place} text.more[{i}] is {length} characters, limit {MAX_TEXT}.")
                })
            })
            .collect();
        if !long.is_empty() {
            long.into_iter().for_each(|line| p.add(line));
            return None;
        }
        if sent.len() > MAX_MORE {
            p.add(format!(
                "{place} text.more has {} texts, limit {MAX_MORE}.",
                sent.len()
            ));
            return None;
        }
        p.add(format!("{place} text.more is 1 to {MAX_MORE} more texts, each {{text (up to {MAX_TEXT} characters), size (pixels), y (center, % from the top), family?, weight?, fill?}}: what is left out is the first text's."));
        return None;
    };
    let mut out = Vec::new();
    for line in lines {
        let mut family = first.get("family").cloned().unwrap_or(Value::Null);
        if let Some(asked) = line["family"].as_str()
            && Some(asked.trim()) != first.get("family").and_then(Value::as_str)
        {
            match ctx.family(asked) {
                Ok(found) => family = json!(found),
                Err(near) => p.add_near(
                    format!(
                        "{place} text.more family {} is not a font kino has (library {{topic:\"fonts\", search:{}}}).",
                        quoted(&line["family"]),
                        quoted(&line["family"])
                    ),
                    near,
                ),
            }
        }
        out.push(json!({
            "text": line["text"].as_str().unwrap_or("").trim(),
            "family": family,
            "weight": line.get("weight").cloned().unwrap_or_else(|| first.get("weight").cloned().unwrap_or(Value::Null)),
            "size": round(resolve_text_size(line["size"].as_f64().unwrap_or(0.0), frame_height), 1),
            "y": round(line["y"].as_f64().unwrap_or(0.0), 1),
            "fill": line.get("fill").and_then(Value::as_str).and_then(long_hex).map_or_else(
                || first.get("fill").cloned().unwrap_or(Value::Null),
                Value::String,
            ),
        }));
    }
    Some(Value::Array(out))
}

/// text: "none", or {text, family, weight, size, y, fill} with direction-derived defaults, in a
/// font kino has or locked in the brief.
fn board_text(
    value: Option<&Value>,
    place: &str,
    frame_height: f64,
    defaults: &TextDefaults,
    ctx: &Ctx<'_>,
    p: &mut Problems,
    notes: &mut Vec<String>,
) -> Value {
    if is_none(value) {
        return json!(NONE);
    }
    let keys = [
        "text", "family", "weight", "size", "y", "fill", "until", "more",
    ];
    let given = value.and_then(Value::as_object);
    let words = given
        .and_then(|g| g.get("text"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let long = words.chars().count() > MAX_TEXT;
    if long {
        p.add(format!(
            "{place} text.text is {} characters, limit {MAX_TEXT}.",
            words.chars().count()
        ));
    }
    let shape_ok = given.is_some_and(|g| {
        g.keys().all(|k| keys.contains(&k.as_str()))
            && !words.is_empty()
            && g.get("family")
                .is_none_or(|f| f.as_str().is_some_and(|f| !f.trim().is_empty()))
    });
    let Some(given) = given.filter(|_| shape_ok) else {
        p.add(format!("{place} text is \"none\" or {{text (up to {MAX_TEXT} characters), family?, weight?, size?, y?, fill?, until?, more?}}."));
        return json!(NONE);
    };
    let pick = |key: &str, default: Value| given.get(key).cloned().unwrap_or(default);
    let mut text = Map::new();
    text.insert("text".into(), json!(words));
    let asked_family = given
        .get("family")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or(defaults.family.as_str())
        .to_string();
    text.insert("weight".into(), pick("weight", json!(defaults.weight)));
    let size_value = match given.get("size") {
        Some(v) => match v.as_f64() {
            Some(s) => json!(resolve_text_size(s, frame_height)),
            None => v.clone(),
        },
        None => json!(defaults.size_px),
    };
    text.insert("size".into(), size_value);
    text.insert("y".into(), pick("y", json!(defaults.y)));
    text.insert("fill".into(), pick("fill", json!(defaults.fill)));
    if !text["weight"]
        .as_f64()
        .is_some_and(|w| w.fract() == 0.0 && (100.0..=900.0).contains(&w))
    {
        p.add(format!(
            "{place} text weight is a whole number from 100 to 900."
        ));
    }
    if !text["size"]
        .as_f64()
        .is_some_and(|s| s > 0.0 && s <= 2000.0)
    {
        p.add(format!(
            "{place} text size is pixels at the video's size, above 0."
        ));
    }
    if !text["y"]
        .as_f64()
        .is_some_and(|y| (0.0..=100.0).contains(&y))
    {
        p.add(format!(
            "{place} text y is the text's center in % from the top (0 to 100)."
        ));
    }
    match text["fill"].as_str().and_then(long_hex) {
        Some(fill) => {
            text.insert("fill".into(), json!(fill));
        }
        None => p.add(format!(
            "{place} text fill is a hex color such as \"#ffffff\"."
        )),
    }
    match ctx.family(&asked_family) {
        Ok(found) => {
            text.insert("family".into(), json!(found));
        }
        Err(near) => {
            text.insert("family".into(), json!(asked_family));
            p.add_near(
                format!(
                    "{place} text family \"{asked_family}\" is not a font kino has (library {{topic:\"fonts\", search:\"{asked_family}\"}})."
                ),
                near,
            );
        }
    }
    for key in ["size", "y"] {
        if let Some(v) = text[key].as_f64() {
            text.insert(key.into(), json!(round(v, 1)));
        }
    }
    if let Some(until) = given.get("until") {
        if let Some(id) = until.as_str().filter(|id| good_id(id)) {
            text.insert("until".into(), json!(id));
        } else if let Some(second) = until.as_f64().filter(|s| *s > 0.0) {
            text.insert("until".into(), json!(r3(second)));
        } else {
            p.add(format!("{place} text until is the id of the shot the words stay until, or the second of the video they stay until."));
        }
    }
    if let Some(more) = given.get("more") {
        if let Some(lines) = board_more(more, &text.clone(), frame_height, place, ctx, p) {
            text.insert("more".into(), lines);
        }
    } else if [" / ", " | "].iter().any(|mark| words.contains(mark)) {
        let start: String = words.chars().take(40).collect();
        notes.push(format!("board {place} text \"{start}\" is one text, drawn as one line: words in a second place go in text.more:[{{text, size, y}}]"));
    }
    if long {
        json!(NONE)
    } else {
        Value::Object(text)
    }
}

/// sound: "none", {media, what} (a sound to add) and/or {keep} (the clip's own sound).
fn board_sound(
    doc: &Document,
    value: Option<&Value>,
    place: &str,
    plays: Option<(f64, f64)>,
    ctx: &Ctx<'_>,
    p: &mut Problems,
) -> Value {
    if is_none(value) {
        return json!(NONE);
    }
    let rule = format!(
        "{place} sound is \"none\", {{media, what (up to {MAX_WHAT} characters)}} for a sound to add, {{keep:\"all\" | [from, to]}} for the clip's own sound (file seconds), or both"
    );
    let Some(given) = value.and_then(Value::as_object).filter(|g| {
        g.keys()
            .all(|k| ["media", "what", "keep"].contains(&k.as_str()))
    }) else {
        p.add(format!("{rule}."));
        return json!(NONE);
    };
    let mut keep = None;
    if let Some(asked) = given.get("keep") {
        let span = asked
            .as_array()
            .filter(|a| a.len() == 2)
            .and_then(|a| Some((a[0].as_f64()?, a[1].as_f64()?)));
        match plays {
            None => p.add(format!("{place} sound.keep keeps a video clip's own sound: the shot needs a video media and its in.")),
            Some(_) if asked == &json!("all") || asked == &json!(true) => keep = Some(json!("all")),
            Some(_) if !span.is_some_and(|(a, b)| b > a) => p.add(format!("{rule}.")),
            Some((from, to)) => {
                let (a, b) = span.unwrap_or_default();
                if b.min(to) - a.max(from) < 0.1 {
                    p.add(format!(
                        "{place} sound.keep [{a}, {b}] is outside what the shot plays: file {}-{} s.",
                        sec(from),
                        sec(to)
                    ));
                } else {
                    keep = Some(json!([r3(a.max(from)), r3(b.min(to))]));
                }
            }
        }
        if !given.contains_key("media") && !given.contains_key("what") {
            return match keep {
                Some(k) => json!({ "keep": k }),
                None => json!(NONE),
            };
        }
    }
    let what = given.get("what").and_then(Value::as_str).map(str::trim);
    let long = what.is_some_and(|w| w.chars().count() > MAX_WHAT);
    if long {
        p.add(format!(
            "{place} sound.what is {} characters, limit {MAX_WHAT}.",
            what.unwrap_or("").chars().count()
        ));
    }
    let (Some(what), Some(media)) = (
        what.filter(|w| !w.is_empty()),
        given.get("media").and_then(Value::as_str),
    ) else {
        p.add(format!("{rule}."));
        return json!(NONE);
    };
    let file = match ctx.media(doc, media.trim(), &["audio", "video"]) {
        Ok(file) => file,
        Err(near) => {
            p.add_near(
                format!(
                    "{place} sound media \"{media}\" is not an imported sound file (library {{topic:\"media\"}} lists them)."
                ),
                near,
            );
            return json!(NONE);
        }
    };
    if long {
        return json!(NONE);
    }
    let mut out = json!({ "media": file.src, "what": what });
    if let Some(k) = keep {
        out["keep"] = k;
    }
    out
}

/// Every name a board move may have: moves, transitions, recipes and presets, plus the planned
/// craft moves built here (frame) and drift.
fn move_names() -> Vec<String> {
    let mut names: Vec<String> = kino_blocks::scene::moves::fields::SHEETS
        .iter()
        .map(|s| s.name.clone())
        .collect();
    names.extend(
        kino_blocks::scene::transitions::TRANSITIONS
            .iter()
            .map(|(n, _)| n.to_string()),
    );
    names.extend(
        kino_blocks::scene::recipes::RECIPES
            .iter()
            .map(|r| r.name.to_string()),
    );
    names.extend(
        kino_anim::presets::preset_definitions()
            .iter()
            .filter(|d| d.id != "custom-text")
            .map(|d| d.id.clone()),
    );
    names.push("frame".into());
    names.push("drift".into());
    names
}

fn good_ref(text: &str) -> bool {
    regex_lite::Regex::new(r"(?i)^(?:yt:)?([a-z0-9][a-z0-9_-]{0,47})@(\d{1,4}(?:\.\d{1,2})?)$")
        .is_ok_and(|re| re.is_match(text))
}

/// What is wrong with a shot's move, one message per bad field.
fn move_problems(value: &Value, path: &str, names: &[String]) -> Vec<String> {
    let known = |name: &str| names.iter().any(|n| n == name);
    if let Some(given) = value.as_object()
        && given.contains_key("none")
    {
        let mut problems: Vec<String> = given
            .keys()
            .filter(|k| *k != "none")
            .map(|k| {
                format!(
                    "{path}.{k} is not a field of move {{none}}: a shot with no move only says why."
                )
            })
            .collect();
        let reason = given["none"].as_str().map(str::trim).unwrap_or("");
        let length = reason.chars().count();
        if length > MAX_WHY {
            problems.push(format!(
                "{path}.none is {length} characters, limit {MAX_WHY}: one line."
            ));
        } else if reason.is_empty() {
            problems.push(format!("{path}.none is the reason the shot has no designed move (1 to {MAX_WHY} characters)."));
        }
        return problems;
    }
    if value == &json!(NONE) {
        return vec![format!(
            "{path} \"none\" says why: move {{none:\"<reason>\"}}."
        )];
    }
    let Some(given) = value.as_object() else {
        return vec![format!(
            "{path} is {{kind, own:\"<what happens>\"}}, {{kind, name, ref}} or {{none:\"<reason>\"}}."
        )];
    };
    if let Some(own) = given.get("own") {
        let mut problems = Vec::new();
        if let Some(extra) = given
            .keys()
            .find(|k| !["kind", "own"].contains(&k.as_str()))
        {
            problems.push(format!(
                "{path}.{extra} is not a field of a move of your own: {{kind, own}}, with no name and no reference."
            ));
        }
        if !given["kind"]
            .as_str()
            .is_some_and(|k| k == DRAWN || MOVE_KINDS.contains(&k))
        {
            problems.push(format!(
                "{path}.kind is drawn (something that happens in the picture), type, transition, camera or ui."
            ));
        }
        let words = own.as_str().map(str::trim).unwrap_or("");
        let length = words.chars().count();
        if length > MAX_OWN {
            problems.push(format!(
                "{path}.own is {length} characters, limit {MAX_OWN}: what happens and what it is made of."
            ));
        } else if words.split_whitespace().count() < 3 {
            problems.push(format!(
                "{path}.own says what happens and what it is made of, 3 words to {MAX_OWN} characters (\"the title is wax and the flame in the clip melts it\")."
            ));
        }
        return problems;
    }
    let kind = given.get("kind").and_then(Value::as_str).unwrap_or("");
    let plain = kind.trim().to_lowercase();
    if !kind.is_empty()
        && [
            "cut",
            "hard cut",
            "plain cut",
            "straight cut",
            "none",
            "plain",
        ]
        .contains(&plain.as_str())
        && !MOVE_KINDS.contains(&kind)
    {
        return vec![format!(
            "{path}.kind \"{kind}\" is a plain cut, not a designed move: send move {{none:\"cut\"}} (any reason, 1 to {MAX_WHY} characters, in place of \"cut\"), or {{kind, name, ref}} with kind type, transition, camera or ui."
        )];
    }
    let mut problems: Vec<String> = given
        .keys()
        .filter(|k| !["kind", "name", "ref", "planned"].contains(&k.as_str()))
        .map(|k| {
            format!("{path}.{k} is not a field of a move (kind, name, ref, planned; or kind, own).")
        })
        .collect();
    if !MOVE_KINDS.contains(&kind) {
        problems.push(format!(
            "{path}.kind is type, transition, camera or ui; something drawn by your own program is {{kind:\"drawn\", own:\"<what happens>\"}}."
        ));
    }
    let name = given
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let planned = given.get("planned");
    if planned.is_some_and(|v| v != &json!(true)) {
        problems.push(format!("{path}.planned is true or left out."));
    }
    if name.is_empty() {
        problems.push(format!(
            "{path}.name is a kino move or preset (library {{topic:\"moves\"}})."
        ));
    } else if planned == Some(&json!(true)) {
        if !PLANNED_MOVES.contains(&name) {
            problems.push(format!(
                "{path}.name \"{name}\" is not a planned move: planned are {}. A move of your own needs no name: {{kind, own:\"<what happens>\"}}.",
                PLANNED_MOVES.join(", ")
            ));
        }
    } else if !known(name) {
        problems.push(if PLANNED_MOVES.contains(&name) {
            format!("{path}.name \"{name}\" is planned, not built yet: add planned: true.")
        } else {
            let near = closest(name, names, 3);
            if near.is_empty() {
                format!(
                    "{path}.name \"{name}\" is not a kino move or preset (library {{topic:\"moves\"}}). A move of your own needs no name: {{kind, own:\"<what happens>\"}}."
                )
            } else {
                let named: Vec<String> = near.iter().map(|n| format!("\"{n}\"")).collect();
                format!(
                    "{path}.name \"{name}\" is not a kino move or preset: did you mean {}? (library {{topic:\"moves\"}} lists them all.)",
                    named.join(" or ")
                )
            }
        });
    }
    if !given
        .get("ref")
        .and_then(Value::as_str)
        .is_some_and(|r| good_ref(r.trim()))
    {
        problems.push(format!("{path}.ref is \"<reference key>@<seconds>\", the reference moment it copies (e.g. \"app-trailer@3.2\")."));
    }
    problems
}

/// One shot, checked and filled in, or what is wrong with it.
#[allow(clippy::too_many_arguments)]
fn board_shot(
    doc: &Document,
    frame: (f64, f64, f64),
    raw: &Value,
    n: usize,
    last: bool,
    names: &[String],
    ctx: &Ctx<'_>,
    p: &mut Problems,
    notes: &mut Vec<String>,
) -> Map<String, Value> {
    let Some(given) = raw.as_object() else {
        p.add(format!(
            "shot {n} is {{cue, dur, pacing, media, in, crop, subject, follow, text, sound, why}}."
        ));
        return Map::new();
    };
    let mut shot = given.clone();
    let keys = [
        "id", "cue", "dur", "pacing", "media", "in", "crop", "subject", "follow", "text", "sound",
        "move", "why", "speed", "lift", "drop", "alts",
    ];
    if let Some(extra) = shot.keys().find(|k| !keys.contains(&k.as_str())) {
        let all: Vec<String> = keys.iter().map(|k| k.to_string()).collect();
        p.add_near(
            format!(
                "shot {n} has no field \"{extra}\"; a shot has {}.",
                keys.join(", ")
            ),
            closest(extra, &all, 3),
        );
    }
    let missing: Vec<&str> = SHOT_LAYERS
        .iter()
        .copied()
        .filter(|layer| shot.get(*layer).is_none_or(Value::is_null))
        .collect();
    for layer in &missing {
        p.add(format!(
            "shot {n} has no {layer}: say \"none\" if there is no {layer}."
        ));
    }
    if let Some(id) = shot.get("id")
        && !id.as_str().is_some_and(good_id)
    {
        p.add(format!(
            "shot {n} id is 1 to 24 letters, digits, dashes or underscores."
        ));
    }
    let cue = num(shot.get("cue"));
    let dur = num(shot.get("dur"));
    if !cue.is_some_and(|c| c >= 0.0) {
        p.add(format!("shot {n} has no cue: its start in seconds."));
    }
    if !dur.is_some_and(|d| d > 0.0) {
        p.add(format!("shot {n} has no dur: its length in seconds."));
    }
    let speed_given = num(shot.get("speed"));
    let speed_ok = speed_given.is_some_and(|s| (0.05..=16.0).contains(&s));
    if shot.contains_key("speed") && !speed_ok {
        p.add(format!(
            "shot {n} speed is the clip's playback speed, 0.05 to 16 (default 1)."
        ));
    }
    let speed = if speed_ok {
        speed_given.unwrap_or(1.0)
    } else {
        1.0
    };
    let pacing = shot
        .get("pacing")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let pacing = pacing.as_str();
    if !PACING.contains(&pacing) {
        let all: Vec<String> = PACING.iter().map(|s| s.to_string()).collect();
        p.add_near(
            if shot.contains_key("pacing") {
                format!("shot {n} pacing is beat_cut, phrase_flow or free.")
            } else {
                format!("shot {n} has no pacing: beat_cut, phrase_flow or free.")
            },
            closest(pacing, &all, 3),
        );
    }
    let why = board_why(shot.get("why"), &format!("shot {n}"), p);
    // A move named by an alias or spelled another way is saved under the name it stands for.
    if let Some(asked) = shot
        .get("move")
        .and_then(|m| m.get("name"))
        .and_then(Value::as_str)
        .map(str::to_string)
    {
        let spelled = asked
            .trim()
            .to_lowercase()
            .split(|c: char| c.is_whitespace() || c == '_')
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        let alias = match spelled.as_str() {
            "slow-push" | "push-in" | "zoom-in" => Some("push".to_string()),
            "kicker-headline" => Some("headline-write".to_string()),
            _ if !spelled.is_empty() && spelled != asked && names.contains(&spelled) => {
                Some(spelled.clone())
            }
            _ => None,
        };
        if let Some(alias) = alias
            && !names.contains(&asked)
        {
            notes.push(format!("shot {n} move \"{asked}\" -> {alias}"));
            if let Some(m) = shot.get_mut("move").and_then(Value::as_object_mut) {
                m.insert("name".into(), json!(alias));
            }
        }
    }
    let move_wrong = shot
        .get("move")
        .map(|m| move_problems(m, &format!("shot {n} move"), names))
        .unwrap_or_default();
    for message in &move_wrong {
        p.add(message.clone());
    }
    if !missing.is_empty() {
        return Map::new();
    }
    let lift_explicit_false = shot.get("lift") == Some(&Value::Bool(false));
    let lift = match shot.get("lift") {
        None | Some(Value::Bool(false)) => None,
        Some(Value::Bool(true)) => Some(json!(true)),
        Some(other) => match other.as_f64().filter(|l| *l > 0.0 && *l <= 255.0) {
            Some(l) => Some(json!(l.round())),
            None => {
                p.add(format!("shot {n} lift is true (lift_dark toward the other shots' median brightness) or the mean luma to reach, 1 to 255."));
                None
            }
        },
    };
    let drop = shot.get("drop");
    if drop.is_some_and(|d| d != &json!(false) && d != &json!(true)) {
        p.add(format!(
            "shot {n} drop is true (the song's drop lands on this shot's cut) or left out."
        ));
    }
    let mut result = Map::new();
    if let Some(id) = shot.get("id") {
        result.insert("id".into(), id.clone());
    }
    result.insert("cue".into(), json!(r3(cue.unwrap_or(0.0))));
    result.insert("dur".into(), json!(r3(dur.unwrap_or(0.0))));
    result.insert("pacing".into(), json!(pacing));
    if speed != 1.0 {
        result.insert("speed".into(), json!(r3(speed)));
    }
    if let Some(l) = lift.clone() {
        result.insert("lift".into(), l);
    }
    if drop == Some(&json!(true)) {
        result.insert("drop".into(), json!(true));
    }
    let place = format!("shot {n}");
    let (mut fields, file) = board_footage(doc, &shot, &place, None, (frame.0, frame.1), ctx, p);
    let mut follow = shot.get("follow").and_then(Value::as_str).unwrap_or("");
    // "none" on a video is what every other empty field says: it holds steady.
    if follow == NONE && file.as_ref().is_some_and(|f| f.kind == "video") {
        follow = "steady";
    }
    if follow != NONE && !FOLLOW.contains(&follow) {
        let all: Vec<String> = FOLLOW.iter().map(|s| s.to_string()).collect();
        p.add_near(
            format!("shot {n} follow is steady, track, sweep or \"none\"."),
            closest(follow, &all, 3),
        );
    }
    if is_none(shot.get("media"))
        && ["in", "crop", "subject", "follow"]
            .iter()
            .any(|k| !is_none(shot.get(*k)))
    {
        p.add(format!(
            "shot {n} has no media, so in, crop, subject and follow are \"none\"."
        ));
    }
    let mut start = num(shot.get("in"));
    let video = file.as_ref().is_some_and(|f| f.kind == "video");
    let media_record = file.as_ref().and_then(|f| ctx.media_record(&f.src));
    // Craft default 1: auto-slide video `in` off detected source cuts to avoid flash cuts.
    if let (Some(f), Some(record), Some(at), Some(d)) = (
        file.as_ref().filter(|f| f.kind == "video"),
        media_record,
        start.filter(|s| *s >= 0.0),
        dur.filter(|d| *d > 0.0),
    ) {
        let cuts = source_cuts_of(record);
        if let Some((slid, avoided)) = slide_in_off_cuts(at, d * speed, f.duration, &cuts) {
            start = Some(slid);
            fields.insert("in".into(), json!(slid));
            notes.push(format!(
                "shot {n} auto-slide: in {} -> {} s (cleared source cut at {} s)",
                sec(at),
                sec(slid),
                sec(avoided)
            ));
        }
    }
    // Craft default 2: auto-apply dark-footage lift when source luma is very dark.
    let clip_luma = media_record.and_then(|record| {
        let at = start.unwrap_or(0.0);
        let span_end = dur.map_or(f64::MAX, |d| at + d * speed);
        clip_luma_255(record, at, span_end)
    });
    if lift.is_none()
        && !lift_explicit_false
        && file.is_some()
        && let Some(luma) = clip_luma.filter(|l| *l < DARK_LUMA_255)
    {
        result.insert("lift".into(), json!(true));
        notes.push(format!(
            "shot {n} auto-lift: dark clip (luma {}/255) will lift on compose",
            luma.round() as i64
        ));
    }
    if let Some(f) = file.as_ref().filter(|f| f.kind == "video") {
        match (start.filter(|s| *s >= 0.0), dur) {
            (None, _) => p.add(format!(
                "shot {n} is a video: in is the file second it starts at (0 or more)."
            )),
            (Some(at), Some(d)) if f.duration > 0.0 && at + d * speed > f.duration + ONE_FRAME => {
                let left = f.duration - at;
                let floor2 = |v: f64| (v * 100.0 + 1e-6).floor() / 100.0;
                let fit_speed = if left > 0.0 { floor2(left / d) } else { 0.0 };
                let fit_in = floor2(f.duration - d * speed);
                let fit_dur = if left > 0.0 {
                    floor2(left / speed)
                } else {
                    0.0
                };
                let mut fixes = Vec::new();
                if fit_speed >= 0.05 {
                    fixes.push(format!(
                        "speed {fit_speed} (the clip plays slower and fills the {} s shot)",
                        sec(d)
                    ));
                }
                if fit_in >= 0.0 {
                    fixes.push(format!(
                        "in {fit_in} (the same {} s, from earlier in the file)",
                        sec(d)
                    ));
                }
                if fit_dur > 0.0 && !last {
                    fixes.push(format!(
                        "dur {fit_dur} with shot {} starting at {} s and {} s longer",
                        n + 1,
                        sec(cue.unwrap_or(0.0) + fit_dur),
                        sec(d - fit_dur)
                    ));
                }
                let say = if fixes.is_empty() {
                    format!(
                        " The file plays {} s at most: another clip, or a shot of at most {} s.",
                        sec(f.duration),
                        sec(f.duration / 0.05)
                    )
                } else {
                    format!(" Send {}.", fixes.join(", or "))
                };
                p.add(format!(
                    "shot {n} needs {} s of {} from {} s, but the file ends at {} s.{say}",
                    sec(d * speed),
                    f.name,
                    sec(at),
                    sec(f.duration)
                ));
            }
            _ => {}
        }
        if !FOLLOW.contains(&follow) {
            p.add(format!(
                "shot {n} is a video: follow is steady, track or sweep."
            ));
        }
    }
    if let Some(f) = file.as_ref() {
        if f.kind == "image" && !is_none(shot.get("in")) {
            p.add(format!("shot {n} is a picture: in is \"none\"."));
        }
        if is_none(shot.get("crop")) {
            p.add(format!("shot {n} shows {}, so crop \"none\" is not accepted: send crop \"whole\" (no crop, the whole frame of the file shows), or [x, y, w, h] in % of the source.", f.name));
        }
    }
    let scene_index = main_scene(doc).unwrap_or(0);
    let text_defaults = derive_text_defaults(
        doc,
        scene_index,
        frame.1,
        ctx.brief,
        ctx.fonts,
        ShotTextContext {
            has_media: file.is_some(),
            subject: fields.get("subject"),
            clip_luma,
        },
    );
    result.extend(fields);
    result.insert("follow".into(), json!(follow));
    result.insert(
        "text".into(),
        board_text(
            shot.get("text"),
            &place,
            frame.1,
            &text_defaults,
            ctx,
            p,
            notes,
        ),
    );
    let plays = match (video, start, dur) {
        (true, Some(at), Some(d)) => Some((at, r3(at + d * speed))),
        _ => None,
    };
    result.insert(
        "sound".into(),
        board_sound(doc, shot.get("sound"), &place, plays, ctx, p),
    );
    if move_wrong.is_empty()
        && let Some(m) = shot.get("move")
    {
        result.insert("move".into(), m.clone());
    }
    result.insert("why".into(), json!(why));
    let alts = shot.get("alts").cloned().unwrap_or(json!([]));
    let list = alts.as_array().cloned().unwrap_or_default();
    if !alts.is_array() || list.len() > MAX_ALTS {
        let sent = if list.len() > MAX_ALTS {
            format!(" You sent {}.", list.len())
        } else {
            String::new()
        };
        p.add(format!("shot {n} alts is a list of at most {MAX_ALTS} options {{media?, in?, crop?, subject?, why}}.{sent}"));
    }
    let mut options = Vec::new();
    for (index, alt) in list.iter().enumerate() {
        let place = format!("shot {n} option {}", index + 1);
        let Some(given) = alt.as_object().filter(|a| {
            a.keys()
                .all(|k| ["media", "in", "crop", "subject", "why"].contains(&k.as_str()))
        }) else {
            p.add(format!("{place} is {{media?, in?, crop?, subject?, why}}."));
            options.push(json!({}));
            continue;
        };
        let mut filled = Map::new();
        for key in ["in", "crop", "subject"] {
            filled.insert(key.into(), json!(NONE));
        }
        filled.extend(given.clone());
        filled.entry("media").or_insert(json!(NONE));
        let (mut option, _) = board_footage(
            doc,
            &filled,
            &place,
            Some(given),
            (frame.0, frame.1),
            ctx,
            p,
        );
        option.insert("why".into(), json!(board_why(given.get("why"), &place, p)));
        options.push(Value::Object(option));
    }
    result.insert("alts".into(), Value::Array(options));
    result
}

/// Gives each shot sent without an id the id of the shot it continues (`keepShotIds`).
fn keep_shot_ids(shots: &mut [Map<String, Value>], previous: &[Value]) {
    let id_of = |v: &Map<String, Value>| v.get("id").and_then(Value::as_str).map(str::to_string);
    let sent: HashSet<String> = shots.iter().filter_map(id_of).collect();
    let free: Vec<&Value> = previous
        .iter()
        .filter(|old| !old["id"].as_str().is_some_and(|id| sent.contains(id)))
        .collect();
    fn words(value: Option<&Value>) -> Option<String> {
        value
            .and_then(|t| t.get("text"))
            .and_then(Value::as_str)
            .map(str::to_string)
    }
    fn distance(shot: &Map<String, Value>, old: &Value) -> Option<f64> {
        let media = shot.get("media").and_then(Value::as_str).unwrap_or(NONE);
        let old_media = old["media"].as_str().unwrap_or("");
        if media != NONE
            && media == old_media
            && let (Some(a), Some(b)) = (num(shot.get("in")), old["in"].as_f64())
        {
            let apart = (a - b).abs();
            return (apart <= 1.0).then_some(apart);
        }
        let said = words(shot.get("text"));
        if media == NONE && old_media == NONE && said.is_some() && said == words(old.get("text")) {
            let a = num(shot.get("cue")).unwrap_or(0.0);
            let b = old["cue"].as_f64().unwrap_or(0.0);
            return Some((a - b).abs() / 600.0);
        }
        None
    }
    let mut pairs: Vec<(usize, String, f64)> = Vec::new();
    for (index, shot) in shots.iter().enumerate() {
        if id_of(shot).is_some() {
            continue;
        }
        for old in &free {
            if let (Some(d), Some(id)) = (distance(shot, old), old["id"].as_str()) {
                pairs.push((index, id.to_string(), d));
            }
        }
    }
    pairs.sort_by(|a, b| a.2.total_cmp(&b.2));
    let mut claimed: HashSet<String> = HashSet::new();
    for (index, id, _) in pairs {
        if id_of(&shots[index]).is_none() && !claimed.contains(&id) {
            shots[index].insert("id".into(), json!(id));
            claimed.insert(id);
        }
    }
    for index in 0..shots.len() {
        let Some(old_id) = previous.get(index).and_then(|o| o["id"].as_str()) else {
            continue;
        };
        let taken = shots
            .iter()
            .any(|s| s.get("id").and_then(Value::as_str) == Some(old_id));
        if id_of(&shots[index]).is_none()
            && !sent.contains(old_id)
            && !claimed.contains(old_id)
            && !taken
        {
            shots[index].insert("id".into(), json!(old_id));
            claimed.insert(old_id.to_string());
        }
    }
    let numbers = previous
        .iter()
        .filter_map(|o| o["id"].as_str().map(str::to_string))
        .chain(shots.iter().filter_map(id_of))
        .filter_map(|id| id.strip_prefix('S').and_then(|d| d.parse::<u64>().ok()));
    let mut next = numbers.max().unwrap_or(0);
    for shot in shots.iter_mut() {
        if !shot.contains_key("id") {
            next += 1;
            shot.insert("id".into(), json!(format!("S{next}")));
        }
    }
}

/// Infer move kind (`camera`, `type`, `ui`, `transition`) for a minimal string shorthand move.
fn infer_move_kind(name: &str) -> &'static str {
    match name {
        "push" | "drift" | "whip" | "roll" | "frame" | "carry" | "focus-band" => "camera",
        "ui-plane" => "ui",
        "light-sweep" | "assemble" => "transition",
        _ => "type",
    }
}

/// Normalize a minimal string move shorthand into the canonical `{none}` or `{kind, name, ref}` shape.
fn normalize_move_shorthand(raw: &str, cue: f64, names: &[String]) -> Value {
    let trimmed = raw.trim();
    let lower = trimmed
        .to_lowercase()
        .split(|c: char| c.is_whitespace() || c == '_')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if matches!(
        lower.as_str(),
        "" | "none" | "cut" | "hard-cut" | "plain-cut" | "straight-cut" | "plain"
    ) {
        return json!({ "none": "clean cut" });
    }
    // Words that describe a move, not a name from the list: a move of its own.
    if trimmed.split_whitespace().count() >= 4 && !names.contains(&lower) {
        return json!({ "kind": "type", "own": trimmed });
    }
    let mapped = match lower.as_str() {
        "slow-push" | "push-in" | "zoom-in" => "push",
        "kicker-headline" => "headline-write",
        other => other,
    };
    let cue_label = format!("{:.2}", cue.clamp(0.0, 9999.0));
    let cue_clean = cue_label.trim_end_matches('0').trim_end_matches('.');
    let mut obj = json!({
        "kind": infer_move_kind(mapped),
        "name": mapped,
        "ref": format!("auto@{cue_clean}"),
    });
    if !names.iter().any(|n| n == mapped) && PLANNED_MOVES.contains(&mapped) {
        obj["planned"] = json!(true);
    }
    obj
}

/// Snap `time` to the nearest beat on `rhythm` grid (`offset + k * 60/bpm`), clamped >= `min_time`.
fn snap_to_rhythm(time: f64, min_time: f64, rhythm: &kino_schema::Rhythm) -> f64 {
    if !rhythm.bpm.is_finite() || rhythm.bpm <= 0.0 {
        return time.max(min_time);
    }
    let period = 60.0 / rhythm.bpm;
    let offset = if rhythm.offset.is_finite() {
        rhythm.offset
    } else {
        0.0
    };
    let k = ((time - offset) / period).round();
    let snapped = offset + k * period;
    if snapped >= min_time - 1e-4 {
        r3(snapped.max(min_time))
    } else {
        let next_k = ((min_time - offset) / period).ceil();
        r3((offset + next_k * period).max(min_time))
    }
}

/// Fill omitted fields on minimal-intent board shots without altering explicit full 12-field shots.
/// Computes sequential (or `document.rhythm` beat-snapped) `cue` timestamps with zero gaps/overlaps,
/// full-frame focal `crop`, `pacing`, `follow`, and `sound`.
#[allow(clippy::too_many_arguments)]
fn normalize_minimal_shot(
    doc: &Document,
    raw: &Value,
    index: usize,
    total: usize,
    cursor: &mut f64,
    scene_duration: f64,
    names: &[String],
    ctx: &Ctx<'_>,
) -> Value {
    let Some(given) = raw.as_object() else {
        return raw.clone();
    };
    let mut shot = given.clone();
    let is_last = index + 1 == total;
    let remaining_shots = (total.saturating_sub(index)).max(1) as f64;
    let remaining_time = (scene_duration - *cursor).max(0.5);

    let explicit_cue = num(shot.get("cue")).filter(|c| *c >= 0.0);
    let cue = explicit_cue.unwrap_or_else(|| r3(*cursor));
    let explicit_dur = num(shot.get("dur")).filter(|d| *d > 0.0);
    let raw_dur = explicit_dur.unwrap_or_else(|| r3((remaining_time / remaining_shots).max(0.5)));

    let dur = if explicit_cue.is_none()
        && explicit_dur.is_none()
        && let Some(rhythm) = doc.rhythm.as_ref().filter(|r| r.bpm > 0.0)
    {
        if is_last && scene_duration > cue + 0.1 {
            r3(scene_duration - cue)
        } else {
            let snapped_end = snap_to_rhythm(cue + raw_dur, cue + 0.25, rhythm);
            let bounded_end = if is_last && scene_duration > cue + 0.25 {
                snapped_end.min(scene_duration)
            } else {
                snapped_end
            };
            r3((bounded_end - cue).max(0.25))
        }
    } else {
        r3(raw_dur)
    };

    if explicit_cue.is_none() {
        shot.insert("cue".into(), json!(cue));
    }
    if explicit_dur.is_none() {
        shot.insert("dur".into(), json!(dur));
    }
    *cursor = r3(cue + dur);

    if shot.get("pacing").is_none_or(Value::is_null) {
        let default_pacing = if doc.rhythm.is_some() {
            "beat_cut"
        } else {
            "phrase_flow"
        };
        shot.insert("pacing".into(), json!(default_pacing));
    }
    if shot.get("media").is_none_or(Value::is_null) {
        shot.insert("media".into(), json!(NONE));
    }

    let media_is_none = is_none(shot.get("media"));
    let media_kind = if media_is_none {
        None
    } else {
        shot.get("media")
            .and_then(Value::as_str)
            .and_then(|m| ctx.media(doc, m, &["video", "image"]).ok())
            .map(|f| f.kind.to_string())
    };
    let is_video = media_kind.as_deref() == Some("video");

    if shot.get("in").is_none_or(Value::is_null) {
        shot.insert("in".into(), if is_video { json!(0) } else { json!(NONE) });
    }
    if shot.get("crop").is_none_or(Value::is_null) {
        shot.insert(
            "crop".into(),
            if media_is_none {
                json!(NONE)
            } else {
                json!(WHOLE)
            },
        );
    }
    if shot.get("subject").is_none_or(Value::is_null) {
        shot.insert("subject".into(), json!(NONE));
    }
    if shot.get("follow").is_none_or(Value::is_null) {
        shot.insert(
            "follow".into(),
            if is_video {
                json!("steady")
            } else {
                json!(NONE)
            },
        );
    }
    if let Some(text_str) = shot.get("text").and_then(Value::as_str) {
        let trimmed = text_str.trim();
        if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case(NONE) {
            shot.insert("text".into(), json!({ "text": trimmed }));
        }
    } else if shot.get("text").is_none_or(Value::is_null) {
        shot.insert("text".into(), json!(NONE));
    }
    if shot.get("sound").is_none_or(Value::is_null) {
        shot.insert("sound".into(), json!(NONE));
    }
    if let Some(move_str) = shot.get("move").and_then(Value::as_str) {
        shot.insert(
            "move".into(),
            normalize_move_shorthand(move_str, cue, names),
        );
        // Words for a shot with no text of its own say what is drawn.
        if shot["move"].get("own").is_some() && is_none(shot.get("text")) {
            shot["move"]["kind"] = json!(DRAWN);
        }
    }
    if let Some(own) = shot.get_mut("move").and_then(Value::as_object_mut)
        && own.contains_key("own")
        && !own.contains_key("kind")
    {
        own.insert("kind".into(), json!(DRAWN));
    }
    if shot.get("why").is_none_or(Value::is_null) {
        let reason = shot
            .get("text")
            .and_then(|t| t.get("text"))
            .and_then(Value::as_str)
            .map(|t| t.chars().take(MAX_WHY).collect::<String>())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                shot.get("move")
                    .and_then(|m| m.get("name"))
                    .and_then(Value::as_str)
                    .map(|m| format!("{m} beat"))
            })
            .unwrap_or_else(|| format!("shot {}", index + 1));
        shot.insert("why".into(), json!(reason));
    }
    Value::Object(shot)
}

/// A board edit: every problem is collected, so the refusal names the first and counts the rest;
/// nothing is saved unless the whole board is right.
fn save_board(
    doc: &mut Document,
    op: &Value,
    ctx: &Ctx<'_>,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    let scene_index = main_scene(doc).ok_or("the board needs a scene: add_scene first.")?;
    let mut p = Problems::default();
    let sent = op.get("shots").and_then(Value::as_array);
    if let Some(shots) = sent {
        grow_unbuilt(doc, given_end(shots), notes);
    }
    let scene_duration = doc.scenes[scene_index].duration;
    let frame = (
        doc.scenes[scene_index].width,
        doc.scenes[scene_index].height,
        scene_duration,
    );
    let names = move_names();
    let default_pacing = op.get("pacing").cloned().filter(|v| !v.is_null());
    let raw_shots: Vec<Value> = sent
        .map(|s| {
            s.iter()
                .take(MAX_SHOTS)
                .map(|shot| {
                    let mut shot = shot.clone();
                    if let (Some(pacing), Some(obj)) = (&default_pacing, shot.as_object_mut())
                        && obj.get("pacing").is_none_or(Value::is_null)
                    {
                        obj.insert("pacing".into(), pacing.clone());
                    }
                    shot
                })
                .collect()
        })
        .unwrap_or_default();
    let mut cursor = 0.0;
    let sent_shots: Vec<Value> = raw_shots
        .iter()
        .enumerate()
        .map(|(index, shot)| {
            normalize_minimal_shot(
                doc,
                shot,
                index,
                raw_shots.len(),
                &mut cursor,
                scene_duration,
                &names,
                ctx,
            )
        })
        .collect();
    let shots_end = (!sent_shots.is_empty())
        .then(|| {
            sent_shots
                .iter()
                .filter_map(|s| Some(num(s.get("cue"))? + num(s.get("dur"))?))
                .filter(|end| *end > 0.0)
                .reduce(f64::max)
        })
        .flatten();
    let mut own_notes = Vec::new();
    let default_music = json!(NONE);
    let music_arg = op
        .get("music")
        .filter(|v| !v.is_null())
        .or(Some(&default_music));
    let music = board_music(
        doc,
        scene_index,
        music_arg,
        shots_end,
        ctx,
        &mut p,
        &mut own_notes,
    );
    let calls = board_list(
        op.get("calls"),
        &format!(
            "calls is at most {MAX_CALLS} of your own calls, each up to {MAX_CALL} characters."
        ),
        MAX_CALLS,
        MAX_CALL,
        "calls",
        &mut p,
    );
    let open = board_list(
        op.get("open"),
        &format!(
            "open is at most {MAX_OPEN} questions for the person, each up to {MAX_ITEM} characters."
        ),
        MAX_OPEN,
        MAX_ITEM,
        "open",
        &mut p,
    );
    if !sent.is_some_and(|s| !s.is_empty() && s.len() <= MAX_SHOTS) {
        p.add(format!(
            "shots is a list of 1 to {MAX_SHOTS} shots. You sent {}.",
            sent.map_or(0, |s| s.len())
        ));
    }
    let mut shots: Vec<Map<String, Value>> = Vec::new();
    for (index, shot) in sent_shots.iter().enumerate() {
        let last = index + 1 == sent_shots.len();
        shots.push(board_shot(
            doc,
            frame,
            shot,
            index + 1,
            last,
            &names,
            ctx,
            &mut p,
            &mut own_notes,
        ));
    }
    let old = saved_board(doc);
    if p.0.is_empty() {
        keep_shot_ids(&mut shots, &old.as_ref().map(shots_of).unwrap_or_default());
        let mut seen: Vec<String> = Vec::new();
        for (index, shot) in shots.iter().enumerate() {
            let id = shot
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if let Some(at) = seen.iter().position(|s| *s == id) {
                p.add(format!(
                    "shot {} id \"{id}\" is shot {}'s too: ids are unique.",
                    index + 1,
                    at + 1
                ));
            }
            seen.push(id);
        }
        for (index, shot) in shots.iter().enumerate() {
            let Some(until) = shot.get("text").and_then(|t| t.get("until")) else {
                continue;
            };
            let later = &seen[index..];
            match until.as_str() {
                Some(id) if !later.iter().any(|l| l == id) => p.add(format!(
                    "shot {} text until \"{id}\" is not this shot or a later one: ids are {}.",
                    index + 1,
                    later.join(", ")
                )),
                None if until.as_f64().unwrap_or(0.0) > frame.2 + ONE_FRAME => p.add(format!(
                    "shot {} text until {} is past the end of the {} s video.",
                    index + 1,
                    until,
                    sec(frame.2)
                )),
                _ => {}
            }
        }
    }
    let shot_values: Vec<Value> = shots.into_iter().map(Value::Object).collect();
    let span = board_span(doc, &music);
    if p.0.is_empty()
        && let Some(gap) = board_coverage(&shot_values, &span)
    {
        p.add(gap);
    }
    if let Some(refusal) = p.refusal() {
        return Err(refusal);
    }
    let rev = old.as_ref().and_then(|o| o["rev"].as_u64()).unwrap_or(0) + 1;
    let board =
        json!({ "rev": rev, "music": music, "calls": calls, "open": open, "shots": shot_values });
    let kept = kept_board(board)?;
    let kept_value = serde_json::to_value(&kept).map_err(|e| e.to_string())?;
    if let Some(mut was) = old.clone() {
        was["rev"] = json!(rev);
        if was == kept_value {
            notes.push(format!("board r{}: no change", rev - 1));
            return Ok(());
        }
    }
    notes.extend(own_notes);
    let first = kept.shots.first().map_or(0.0, |s| s.cue);
    let end = kept.shots.last().map_or(0.0, |s| s.cue + s.dur);
    let count = kept.shots.len();
    notes.push(format!(
        "board r{rev}: {count} shot{}, {}-{} s, {} · look {{mode:\"board\"}} shows it",
        if count == 1 { "" } else { "s" },
        sec(first),
        sec(end),
        span.music
            .map_or("no music".to_string(), |m| format!("music {m}"))
    ));
    let stand_ins: Vec<(usize, String)> = shot_values
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            let text = s.get("text")?.get("text")?.as_str()?;
            kino_audio_plan::captions::placeholder_text(text).map(|_| (i + 1, text.to_string()))
        })
        .collect();
    if !stand_ins.is_empty() {
        let numbers: Vec<String> = stand_ins.iter().map(|(n, _)| n.to_string()).collect();
        let shown: Vec<String> = stand_ins
            .iter()
            .take(3)
            .map(|(_, t)| format!("\"{t}\""))
            .collect();
        let one = stand_ins.len() == 1;
        notes.push(format!(
            "board shot{} {} say{} a stand-in ({}): check blocks the final render while placeholder words stay on screen",
            if one { "" } else { "s" },
            numbers.join(", "),
            if one { "s" } else { "" },
            shown.join(", ")
        ));
    }
    doc.board = Some(kept);
    Ok(())
}

// ---- compose {from:"board"} ----

/// A file as the build needs it.
struct BuildFile {
    width: f64,
    height: f64,
    duration: f64,
    image: bool,
    cuts: Vec<f64>,
}

/// The layer box that shows `crop` filling a W x H frame; "whole" fits the whole source inside.
fn shot_box(crop: Option<[f64; 4]>, source: &BuildFile, frame: (f64, f64)) -> [f64; 4] {
    let (w, h) = frame;
    let ratio = if source.width > 0.0 && source.height > 0.0 {
        source.width / source.height
    } else {
        w / h
    };
    match crop {
        None => {
            let scale = (w / (h * ratio)).min(1.0);
            let (width, height) = (r3(h * ratio * scale), r3(h * scale));
            [r3((w - width) / 2.0), r3((h - height) / 2.0), width, height]
        }
        Some([x, y, _, ch]) => {
            let height = (h * 100.0) / ch;
            let width = height * ratio;
            [
                r3((-x / 100.0) * width),
                r3((-y / 100.0) * height),
                r3(width),
                r3(height),
            ]
        }
    }
}

fn crop_of(shot: &Value) -> Option<[f64; 4]> {
    subject_box(&shot["crop"])
}

/// The second a shot's words stay until when they are held past the shot (`holdEnd`).
fn hold_end(shots: &[Value], shot: &Value) -> Option<f64> {
    let until = shot.get("text")?.get("until")?;
    let cue = shot["cue"].as_f64().unwrap_or(0.0);
    let dur = shot["dur"].as_f64().unwrap_or(0.0);
    let end = match until.as_str() {
        Some(id) => {
            let target = shots.iter().find(|s| s["id"].as_str() == Some(id))?;
            let t_cue = target["cue"].as_f64().unwrap_or(0.0);
            (t_cue >= cue).then(|| t_cue + target["dur"].as_f64().unwrap_or(0.0))?
        }
        None => until.as_f64()?,
    };
    (end > cue + dur + ONE_FRAME).then(|| r3(end))
}

/// What a planned move becomes.
enum Planned {
    /// A camera push: the frame op on the shot's layer.
    Frame {
        layer: String,
        rect: [f64; 4],
        at: f64,
        dur: f64,
    },
    /// A move op on the built layers.
    Move(Map<String, Value>),
}

struct PlannedMove {
    n: usize,
    name: String,
    op: Option<Planned>,
    said: Option<String>,
    reason: String,
    call: Option<String>,
    layer: Option<String>,
    cue: f64,
    dur: f64,
    before: Option<String>,
}

/// A camera push on a footage shot: the 2D camera from the crop to PUSH_KEEP of it over the whole
/// shot, toward the subject box.
fn push_op(
    shot: &Value,
    layer: Option<&str>,
    file: Option<&BuildFile>,
    frame: (f64, f64),
) -> Option<(Planned, String)> {
    let layer = layer?;
    if shot["media"].as_str() == Some(NONE) {
        return None;
    }
    let crop = crop_of(shot);
    let [x, y, w, h] = crop.unwrap_or([0.0, 0.0, 100.0, 100.0]);
    let box_ = shot["subject"]["boxes"]
        .get(0)
        .and_then(subject_box)
        .or_else(|| subject_box(&shot["subject"]["box"]));
    let (cx, cy) = match box_ {
        Some(b) => (b[0] + b[2] / 2.0, b[1] + b[3] / 2.0),
        None => (x + w / 2.0, y + h / 2.0),
    };
    let height = h * PUSH_KEEP;
    let ratio = file
        .filter(|f| f.width > 0.0 && f.height > 0.0)
        .map(|f| (frame.0 / frame.1) / (f.width / f.height));
    let width = match (crop, ratio) {
        (Some(_), Some(r)) => (height * r).min(100.0),
        _ => w * PUSH_KEEP,
    };
    let (low, high) = if width <= w {
        (x, x + w - width)
    } else {
        (0.0, 100.0 - width)
    };
    let left = (cx - width / 2.0).max(low).min(high);
    let top = (cy - height / 2.0).max(y).min(y + h - height);
    let rect = [left, top, width, height].map(|v| round(v, 2));
    let cue = r3(shot["cue"].as_f64().unwrap_or(0.0));
    let dur = r3(shot["dur"].as_f64().unwrap_or(0.0));
    let shown: Vec<String> = rect.iter().map(|v| v.to_string()).collect();
    let said = format!(
        "frame rect [{}] over {} s, toward {}",
        shown.join(", "),
        dur,
        if box_.is_some() {
            "the subject box"
        } else {
            "the crop's middle"
        }
    );
    Some((
        Planned::Frame {
            layer: layer.to_string(),
            rect,
            at: cue,
            dur,
        },
        said,
    ))
}

/// impact-accent on a shot: the measured cue on the shot's cue picks its kind; with none, a hit.
fn accent_op(shot: &Value, layer: Option<&str>, cues: &[Value]) -> Option<(Planned, String)> {
    let layer = layer?;
    let cue_at = shot["cue"].as_f64().unwrap_or(0.0);
    let kind_of = |cue: &Value| -> Option<(&str, &str)> {
        let name = cue["name"].as_str().unwrap_or("");
        let song = name.strip_prefix("song-").and_then(|rest| {
            let (word, digits) = rest.rsplit_once('-')?;
            (!digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())).then_some(word)
        });
        if let Some(word) = song
            && cue["fitted"] == json!(true)
        {
            return Some(if ["break", "dropout"].contains(&word) {
                ("dip", "a rest in the song")
            } else {
                ("flash", "a song seam")
            });
        }
        let top = cue["rank"].as_f64() == Some(1.0) || cue["weight"].as_f64().unwrap_or(0.0) >= 0.6;
        (cue["kind"].as_str() == Some("accent") && top).then_some(("flash", "a top accent"))
    };
    let near = cues
        .iter()
        .filter(|c| {
            c["time"]
                .as_f64()
                .is_some_and(|t| (t - cue_at).abs() <= NEAR_CUE)
                && kind_of(c).is_some()
        })
        .min_by(|a, b| {
            let da = (a["time"].as_f64().unwrap_or(0.0) - cue_at).abs();
            let db = (b["time"].as_f64().unwrap_or(0.0) - cue_at).abs();
            da.total_cmp(&db)
        });
    let mut op = Map::new();
    op.insert("type".into(), json!("move"));
    op.insert("name".into(), json!("impact-accent"));
    op.insert("layerId".into(), json!(layer));
    let said = match near.and_then(|c| Some((c, kind_of(c)?))) {
        Some((cue, (kind, what))) => {
            let name = cue["name"].as_str().unwrap_or("");
            op.insert("kind".into(), json!(kind));
            op.insert("at".into(), json!(format!("cue:{name}")));
            format!(
                "{kind} at cue:{name} ({what}, {} s)",
                r3(cue["time"].as_f64().unwrap_or(0.0))
            )
        }
        None => {
            op.insert("kind".into(), json!("hit"));
            op.insert("at".into(), json!(r3(cue_at)));
            format!(
                "hit at {} s (no song seam or accent within 3 frames)",
                r3(cue_at)
            )
        }
    };
    Some((Planned::Move(op), said))
}

/// The move op a shot's designed move becomes, from the move's own fields.
fn move_op(
    shot: &Value,
    layer: Option<&str>,
    previous: Option<&str>,
    text: Option<&str>,
    cues: &[Value],
    file: Option<&BuildFile>,
    frame: (f64, f64),
) -> Option<(Planned, Option<String>)> {
    let name = shot["move"]["name"].as_str()?;
    let kind = shot["move"]["kind"].as_str().unwrap_or("");
    if name == "push" && kind == "camera" {
        return push_op(shot, layer, file, frame).map(|(p, s)| (p, Some(s)));
    }
    if name == "impact-accent" {
        return accent_op(shot, layer, cues).map(|(p, s)| (p, Some(s)));
    }
    let sheet = kino_blocks::scene::moves::sheet_named(name)?;
    let has = |key: &str| sheet.fields.iter().any(|f| f.key == key);
    let mut op = Map::new();
    op.insert("type".into(), json!("move"));
    op.insert("name".into(), json!(sheet.name));
    op.insert("at".into(), json!(r3(shot["cue"].as_f64().unwrap_or(0.0))));
    if has("from") && has("to") {
        op.insert("from".into(), json!(previous?));
        op.insert("to".into(), json!(layer?));
    } else if has("layer") {
        let target = if kind == "type" && text.is_some() {
            text
        } else {
            layer
        };
        op.insert("layerId".into(), json!(target?));
    } else {
        return None;
    }
    Some((Planned::Move(op), None))
}

/// Why compose could not place a shot's move, and the one call that places it.
fn unplaced_reason(
    shot: &Value,
    layer: Option<&str>,
    previous: Option<&str>,
    file: Option<&BuildFile>,
    frame: (f64, f64),
    n: usize,
) -> (String, Option<String>) {
    let name = shot["move"]["name"].as_str().unwrap_or("");
    let cue = r3(shot["cue"].as_f64().unwrap_or(0.0));
    if name == "push" {
        if shot["media"].as_str() == Some(NONE) || layer.is_none() {
            return (
                "a push moves footage and this shot has no media".into(),
                Some("library {topic:\"moves\"} lists the moves that fit a text card".into()),
            );
        }
        let call = push_op(shot, layer, file, frame).and_then(|(planned, _)| match planned {
            Planned::Frame {
                layer,
                rect,
                at,
                dur,
            } => Some(format!(
                "edit {{ops:[{}]}}",
                json!({ "op": "frame", "layer": layer, "rect": rect, "at": at, "dur": dur })
            )),
            Planned::Move(_) => None,
        });
        return (
            format!(
                "push is built as kind \"camera\"; this shot says kind \"{}\"",
                shot["move"]["kind"].as_str().unwrap_or("")
            ),
            call,
        );
    }
    let Some(sheet) = kino_blocks::scene::moves::sheet_named(name) else {
        return (format!("\"{name}\" is not a move op"), None);
    };
    let has = |key: &str| sheet.fields.iter().any(|f| f.key == key);
    if has("from") && has("to") && previous.is_none() {
        return (
            format!("{name} joins the shot before it, and shot {n} has none"),
            Some(format!(
                "put it on a later shot, or give shot {n} move {{none:\"cut\"}} (edit board)"
            )),
        );
    }
    let mut op = json!({ "op": "move", "name": name, "at": cue });
    if let Some(l) = layer {
        op["layer"] = json!(l);
    }
    (
        format!("{name} needs fields only the shot's material gives"),
        Some(format!(
            "edit {{ops:[{op}]}}, plus the fields library {{topic:\"moves\", name:\"{name}\"}} lists"
        )),
    )
}

fn visibility(layer_id: &str, start: f64, end: Option<f64>) -> Value {
    let mut list = vec![
        json!({ "id": format!("{layer_id}.show"), "name": "Show", "kind": "show", "start": r3(start.max(0.0)) }),
    ];
    if let Some(end) = end {
        list.push(json!({ "id": format!("{layer_id}.hide"), "name": "Hide", "kind": "hide", "start": r3(end) }));
    }
    Value::Array(list)
}

struct Built {
    ops: Vec<Value>,
    moves: Vec<PlannedMove>,
    footage: usize,
    cards: usize,
    held: usize,
    missing: Vec<usize>,
    craft_notes: Vec<String>,
}

/// The ops that build the board (`boardBuildOps`): one layer per shot, at its cue, for its length.
fn build_ops(
    shots: &[Value],
    scene: (&str, f64, f64, f64),
    file_of: &dyn Fn(&str) -> Option<BuildFile>,
    cues: &[Value],
    fallback_text: &TextDefaults,
) -> Built {
    let (scene_id, width, height, duration) = scene;
    let mut built = Built {
        ops: Vec::new(),
        moves: Vec::new(),
        footage: 0,
        cards: 0,
        held: 0,
        missing: Vec::new(),
        craft_notes: Vec::new(),
    };
    let mut on_top = Vec::new();
    let mut previous: Option<String> = None;
    let add = |name: &str, kind: &str, mut props: Value, shown: Value| -> Value {
        let id = uuid::Uuid::new_v4().to_string();
        let visible = match shown {
            Value::Array(_) => shown,
            Value::Object(times) => visibility(
                &id,
                times["start"].as_f64().unwrap_or(0.0),
                times["end"].as_f64(),
            ),
            _ => json!([]),
        };
        props["id"] = json!(id);
        props["name"] = json!(name);
        props["animations"] = visible;
        json!({ "type": "add_layer", "sceneId": scene_id, "layerType": kind, "properties": props })
    };
    for (index, shot) in shots.iter().enumerate() {
        let n = index + 1;
        let id = shot["id"].as_str().map_or(n.to_string(), str::to_string);
        let name = format!("{BUILT_PREFIX}{id}");
        let cue = shot["cue"].as_f64().unwrap_or(0.0);
        let dur = shot["dur"].as_f64().unwrap_or(0.0);
        let end = r3(cue + dur);
        let hides = (end < duration - ONE_FRAME).then_some(end);
        let shown = json!({ "start": cue, "end": hides });
        let mut layer = None;
        let mut file = None;
        let media = shot["media"].as_str().unwrap_or(NONE);
        if media != NONE {
            let Some(found) = file_of(media) else {
                built.missing.push(n);
                continue;
            };
            let crop = if shot["crop"] == json!(WHOLE) {
                None
            } else {
                crop_of(shot)
            };
            let [x, y, w, h] = shot_box(crop, &found, (width, height));
            let mut props = json!({ "src": media, "x": x, "y": y, "width": w, "height": h });
            if !found.image {
                if found.duration > 0.0 {
                    props["mediaSourceDuration"] = json!(found.duration);
                }
                props["mediaStart"] = json!(r3(cue));
                let speed = shot["speed"].as_f64().unwrap_or(1.0);
                let raw_in = shot["in"].as_f64().unwrap_or(0.0);
                let effective_in = if let Some((slid, avoided)) =
                    slide_in_off_cuts(raw_in, dur * speed, found.duration, &found.cuts)
                {
                    built.craft_notes.push(format!(
                        "shot {n} auto-slide: in {} -> {} s (cleared source cut at {} s)",
                        sec(raw_in),
                        sec(slid),
                        sec(avoided)
                    ));
                    slid
                } else {
                    raw_in
                };
                props["mediaOffset"] = json!(r3(effective_in));
                props["mediaDuration"] = json!(r3(dur));
                if speed != 1.0 {
                    props["mediaSpeed"] = json!(speed);
                }
                props["mediaFreeze"] = json!("both");
            }
            let kind = if found.image { "image" } else { "video" };
            built.ops.push(add(&name, kind, props, shown.clone()));
            layer = Some(name.clone());
            built.footage += 1;
            file = Some(found);
        }
        let mut text_name = None;
        let words = &shot["text"];
        if words.get("text").and_then(Value::as_str).is_some() {
            let own = if layer.is_some() {
                format!("{name}-text")
            } else {
                name.clone()
            };
            let stays = hold_end(shots, shot);
            let lasts = match stays {
                None => shown.clone(),
                Some(until) => {
                    json!({ "start": cue, "end": (until < duration - ONE_FRAME).then_some(until) })
                }
            };
            let line = |t: &Value| {
                let size = t["size"].as_f64().unwrap_or(fallback_text.size_px);
                let tall = r3(size * 1.3);
                let raw_y =
                    (t["y"].as_f64().unwrap_or(fallback_text.y) / 100.0) * height - tall / 2.0;
                let safe_pad = height * 0.08;
                let max_y = (height - tall - safe_pad).max(0.0);
                let clamped_y = r3(raw_y.clamp(safe_pad.min(max_y), max_y));
                let family = t["family"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(fallback_text.family.as_str());
                let weight = t["weight"].as_u64().unwrap_or(fallback_text.weight);
                let fill = t["fill"]
                    .as_str()
                    .filter(|s| is_solid_paint(s))
                    .unwrap_or(fallback_text.fill.as_str());
                json!({
                    "text": t["text"], "fontFamily": family, "fontWeight": weight,
                    "fontSize": size, "fill": fill, "textAlign": "center",
                    "x": r3(width * 0.08), "width": r3(width * 0.84), "height": tall,
                    "y": clamped_y,
                })
            };
            let mut made = vec![add(&own, "text", line(words), lasts.clone())];
            for (i, more) in words["more"].as_array().into_iter().flatten().enumerate() {
                made.push(add(
                    &format!("{own}-{}", i + 2),
                    "text",
                    line(more),
                    lasts.clone(),
                ));
            }
            if stays.is_some() {
                on_top.extend(made);
                built.held += 1;
            } else {
                built.ops.extend(made);
            }
            if layer.is_none() {
                built.cards += 1;
            }
            text_name = Some(own);
        }
        let own = layer.clone().or(text_name.clone());
        if let Some(own_move) = shot["move"]["own"].as_str() {
            let kind = shot["move"]["kind"].as_str().unwrap_or("");
            let target = (kind == "type").then_some(text_name.as_deref()).flatten();
            built.moves.push(own_line(
                n,
                own_move,
                kind,
                target.or(own.as_deref()),
                previous.as_deref(),
                (r3(cue), r3(dur)),
                (width, height),
            ));
        }
        let planned = shot["move"]["name"].as_str().is_some() && shot["move"].get("none").is_none();
        if planned {
            let made = move_op(
                shot,
                own.as_deref(),
                previous.as_deref(),
                text_name.as_deref(),
                cues,
                file.as_ref(),
                (width, height),
            );
            let (reason, call) = if made.is_none() {
                unplaced_reason(
                    shot,
                    own.as_deref(),
                    previous.as_deref(),
                    file.as_ref(),
                    (width, height),
                    n,
                )
            } else {
                (String::new(), None)
            };
            let (op, said) = match made {
                Some((op, said)) => (Some(op), said),
                None => (None, None),
            };
            built.moves.push(PlannedMove {
                n,
                name: shot["move"]["name"].as_str().unwrap_or("").to_string(),
                op,
                said,
                reason,
                call,
                layer: own.clone(),
                cue: r3(cue),
                dur: r3(dur),
                before: previous.clone(),
            });
        }
        previous = own;
    }
    built.ops.extend(on_top);
    built
}

/// A move of the shot's own: only the agent can write it, so the receipt carries its words and
/// the call that tries programs for it on the built layer.
fn own_line(
    n: usize,
    words: &str,
    kind: &str,
    layer: Option<&str>,
    before: Option<&str>,
    (cue, dur): (f64, f64),
    (width, height): (f64, f64),
) -> PlannedMove {
    let sheet = format!("drawn-{n}");
    let call = match before.filter(|_| kind == "transition") {
        // Nothing is built for the shot: the program draws all of it, on a sheet of its own.
        _ if layer.is_none() => format!(
            "edit {{ops:[{}, {}]}}",
            json!({ "op": "add_layer", "layerType": "rectangle", "properties": { "name": sheet, "x": 0, "y": 0, "width": width, "height": height }, "start": cue, "duration": dur }),
            json!({ "op": "add_animation", "layer": sheet, "effect": "program", "code": "<WGSL>", "start": cue, "duration": dur })
        ),
        Some(before) => format!(
            "edit {{ops:[{}]}}",
            json!({ "op": "transition", "name": "program", "out": before, "in": layer, "code": "<WGSL>" })
        ),
        None => format!(
            "look {}",
            json!({ "mode": "variants", "layer": layer, "programs": [{ "name": "<try>", "code": "<WGSL>", "start": cue, "duration": dur }, { "grow": true, "count": 6 }] })
        ),
    };
    PlannedMove {
        n,
        name: format!("\"{words}\""),
        op: None,
        said: None,
        reason: "write it as a GPU program (library {topic:\"guide\", name:\"programs\"})".into(),
        call: Some(call),
        layer: Some(layer.unwrap_or(&sheet).to_string()),
        cue,
        dur,
        before: before.map(str::to_string),
    }
}

/// The receipt's words for a move compose could not place: the reason and the one call.
fn unplaced_line(planned: &PlannedMove) -> String {
    let name = &planned.name;
    let layer = planned.layer.as_deref().unwrap_or("");
    let how = planned.call.clone().unwrap_or_else(|| {
        if kino_anim::presets::preset_definition(name).is_some() {
            format!(
                "edit {{ops:[{}]}}",
                json!({ "op": "add_animation", "layer": layer, "preset": name, "start": planned.cue, "duration": planned.dur })
            )
        } else if kino_blocks::scene::transitions::TRANSITIONS
            .iter()
            .any(|(t, _)| t == name)
        {
            match &planned.before {
                Some(before) => format!(
                    "edit {{ops:[{}]}}",
                    json!({ "op": "recipe", "name": name, "out": before, "in": layer })
                ),
                None => format!(
                    "give shot {} move {{none:\"cut\"}} (edit board): a transition joins the shot before it",
                    planned.n
                ),
            }
        } else {
            format!("library {{topic:\"moves\", name:\"{name}\"}} for its fields")
        }
    });
    let reason = if planned.reason.is_empty() {
        "no move op of that name"
    } else {
        planned.reason.as_str()
    };
    format!("shot {} {name}: {reason}: {how}", planned.n)
}

/// Runs one move op on the built document through the move op's own checks and expansion.
fn run_move(
    svc: &crate::AgentService,
    doc: &Document,
    mut op: Map<String, Value>,
    scene_id: &str,
    codes: &kino_store::AgentCodes,
    fonts: &FontRegistry,
) -> Result<(Document, Vec<String>), String> {
    let codes = assign_codes(codes, doc, &Default::default());
    let mut resolver = RefResolver::new(doc, &codes);
    op.insert("sceneId".into(), json!(scene_id));
    crate::scene_ops::prepare(&mut op, doc, &mut resolver, scene_id).map_err(|(m, _)| m)?;
    let look_told = Cell::new(false);
    let records = OnceCell::new();
    let expansion = crate::scene_ops::SceneBuilder {
        doc,
        fonts,
        library: svc.media(),
        style: None,
        resolver: &resolver,
        look_told: &look_told,
        records: &records,
    }
    .expand(&Value::Object(op))?;
    let applied = apply_operations(doc, &expansion.operations, &OperationContext::default())
        .map_err(|e| e.to_string())?;
    Ok((applied.document, expansion.notes))
}

/// A shot that fades in at its cue starts under the shot before it (`entranceJoinOps`): that
/// shot's Hide moves to the end of the fade.
fn entrance_joins(doc: &mut Document, scene_index: usize, shots: &[Value]) -> Vec<String> {
    let mut notes = Vec::new();
    let layers: Vec<(String, String, Vec<Value>)> = doc.scenes[scene_index]
        .layers
        .iter()
        .map(|l| {
            let anims = l
                .animations
                .iter()
                .filter_map(|a| serde_json::to_value(a).ok())
                .filter(|a| a["enabled"] != json!(false))
                .collect();
            (l.id.clone(), l.name.clone(), anims)
        })
        .collect();
    let by_name = |name: &str| layers.iter().find(|(_, n, _)| n == name);
    let mut before: Option<&(String, String, Vec<Value>)> = None;
    let mut moves: Vec<(String, String, f64, String)> = Vec::new();
    for (index, shot) in shots.iter().enumerate() {
        let n = index + 1;
        if shot["media"].as_str() == Some(NONE) {
            before = None;
            continue;
        }
        let id = shot["id"].as_str().map_or(n.to_string(), str::to_string);
        let layer = by_name(&format!("{BUILT_PREFIX}{id}"));
        let earlier = before;
        before = layer;
        let (Some(layer), Some(earlier)) = (layer, earlier) else {
            continue;
        };
        let cue = shot["cue"].as_f64().unwrap_or(0.0);
        let fade = layer.2.iter().find(|a| {
            let from = a["from"]["opacity"].as_f64();
            a["kind"] == json!("in")
                && from.is_some_and(|f| f < 1.0)
                && a["to"]["opacity"].as_f64() > from
                && (a["start"].as_f64().unwrap_or(-1.0) - cue).abs() <= ENTRANCE_NEAR
        });
        let Some(fade) = fade else { continue };
        let fade_start = fade["start"].as_f64().unwrap_or(0.0);
        let stop_at = r3(fade_start + fade["duration"].as_f64().unwrap_or(0.0));
        let hider = earlier.2.iter().find(|a| {
            a["kind"] == json!("hide")
                && (a["start"].as_f64().unwrap_or(-1.0) - cue).abs() <= ONE_FRAME
        });
        let Some(hider) = hider else { continue };
        let hide_at = hider["start"].as_f64().unwrap_or(0.0);
        if stop_at <= hide_at + 1e-6 {
            continue;
        }
        moves.push((
            earlier.0.clone(),
            hider["id"].as_str().unwrap_or("").to_string(),
            stop_at,
            format!(
                "shot {} stays under shot {n}'s fade in: its Hide moves from {} s to {stop_at} s, where the fade ({}-{stop_at} s, {}) ends",
                n - 1,
                r3(hide_at),
                r3(fade_start),
                fade["name"].as_str().unwrap_or("Fade in")
            ),
        ));
    }
    for (layer_id, anim_id, start, note) in moves {
        let Some(layer) = doc.scenes[scene_index]
            .layers
            .iter_mut()
            .find(|l| l.id == layer_id)
        else {
            continue;
        };
        let changed: Option<Vec<kino_schema::Animation>> = layer
            .animations
            .iter()
            .map(|a| {
                let mut value = serde_json::to_value(a).ok()?;
                if value["id"] == json!(anim_id) {
                    value["start"] = json!(start);
                }
                serde_json::from_value(value).ok()
            })
            .collect();
        if let Some(list) = changed {
            layer.animations = list;
            notes.push(note);
        }
    }
    notes
}

/// The kept stretch of a shot with sound {keep} on the scene's clock (`keptSceneSpan`): the whole
/// shot for "all", else [from, to] file seconds mapped into the shot; `None` when it keeps none or
/// the stretch is under 0.1 s.
fn kept_scene_span(shot: &Value) -> Option<(f64, f64)> {
    let keep = shot["sound"].get("keep")?;
    let cue = shot["cue"].as_f64()?;
    let end = cue + shot["dur"].as_f64()?;
    if keep.is_string() {
        return Some((r3(cue), r3(end)));
    }
    let [a, b] = keep.as_array()?.as_slice() else {
        return None;
    };
    let speed = shot["speed"].as_f64().filter(|s| *s > 0.0).unwrap_or(1.0);
    let at = |file: f64| cue + (file - shot["in"].as_f64().unwrap_or(0.0)) / speed;
    let from = cue.max(at(a.as_f64()?));
    let to = end.min(at(b.as_f64()?));
    (to - from >= 0.1).then(|| (r3(from), r3(to)))
}

/// Under the board's music only a shot with `sound {keep}` plays its clip's sound: found footage
/// often carries its own score, and two songs at once is noise.
fn silence_unkept_shots(scene: &mut kino_schema::Scene, shots: &[Value]) -> Option<String> {
    let unkept: HashSet<String> = shots
        .iter()
        .filter(|shot| kept_scene_span(shot).is_none())
        .map(|shot| format!("{BUILT_PREFIX}{}", shot["id"].as_str().unwrap_or("")))
        .collect();
    let mut silent = 0;
    for layer in &mut scene.layers {
        if layer.layer_type == LayerType::Video && unkept.contains(&layer.name) {
            layer.volume = 0.0;
            silent += 1;
        }
    }
    (silent > 0).then(|| {
        format!(
            "board: {silent} shot{} silent under the music (sound {{keep}} plays a clip's own)",
            if silent == 1 { " plays" } else { "s play" }
        )
    })
}

/// Keeps selected clip sound stretches when building the board: each shot with `sound {keep}` keeps
/// that stretch of its clip's sound with keep_line {from, to, subtitle:false} on the layer this
/// build placed for it (its dip as keep_line sets it), then one duck_audio covers every kept
/// stretch when two or more layers keep sound (a later keep_line's dip replaces the earlier ones).
/// A dip the scene already had stays (duckNone). A refused keep_line is named in the notes and the
/// build goes on.
async fn keep_board_sound(
    svc: &crate::AgentService,
    mut next: Document,
    scene_index: usize,
    shots: &[Value],
    music: Option<&str>,
    brief: Option<&Value>,
) -> (Document, Vec<String>) {
    use kino_audio_plan::keep_line::LINE_NAMES;
    use kino_audio_plan::mix::{DUCK_NAME_DOWN, DUCK_NAME_UP};
    let mut notes = Vec::new();
    let music = music.filter(|m| {
        next.scenes[scene_index]
            .layers
            .iter()
            .any(|l| l.id == *m && matches!(l.layer_type, LayerType::Audio | LayerType::Video))
    });
    if music.is_some() {
        notes.extend(silence_unkept_shots(&mut next.scenes[scene_index], shots));
    }
    let scene = &next.scenes[scene_index];
    let scene_id = scene.id.clone();
    let ducked = scene.layers.iter().any(|l| {
        l.animations
            .iter()
            .any(|a| a.name() == DUCK_NAME_DOWN || a.name() == DUCK_NAME_UP)
    });
    let mut planned: Vec<(usize, Value)> = Vec::new();
    for (index, shot) in shots.iter().enumerate() {
        let Some((from, to)) = kept_scene_span(shot) else {
            continue;
        };
        let name = format!("{BUILT_PREFIX}{}", shot["id"].as_str().unwrap_or(""));
        let Some(layer) = scene
            .layers
            .iter()
            .find(|l| l.name == name && l.layer_type == LayerType::Video)
        else {
            continue;
        };
        if layer
            .animations
            .iter()
            .any(|a| LINE_NAMES.contains(&a.name()))
        {
            continue;
        }
        let mut op = json!({ "type": "keep_line", "sceneId": &scene_id, "layerId": &layer.id, "from": from, "to": to, "subtitle": false });
        if ducked {
            op["duckNone"] = json!(true);
        } else if let Some(music) = music.filter(|m| *m != layer.id) {
            op["duckId"] = json!(music);
        }
        planned.push((index + 1, op));
    }
    if planned.is_empty() {
        return (next, notes);
    }
    let mut kept: Vec<(String, f64, f64)> = Vec::new();
    let mut dip: Option<f64> = None;
    for (n, op) in &planned {
        let prepared = Box::pin(crate::speech_measure::prepare(svc, &next, op, brief)).await;
        let applied = prepared.and_then(|op| {
            apply_operations(
                &next,
                std::slice::from_ref(&op),
                &OperationContext::default(),
            )
            .map_err(|e| e.to_string())
        });
        match applied {
            Ok(applied) => {
                next = applied.document;
                kept.push((
                    op["layerId"].as_str().unwrap_or_default().to_string(),
                    op["from"].as_f64().unwrap_or(0.0),
                    op["to"].as_f64().unwrap_or(0.0),
                ));
                // A line too quiet to reach the music gets the music out (0); one shared dip then
                // follows the last line that reaches the music.
                let duck = applied.reports.first().map(|r| &r.report["duck"]);
                if let Some(to) = duck.and_then(|d| d["to"].as_f64())
                    && (to > 0.0 || dip.is_none())
                {
                    dip = Some(to);
                }
            }
            Err(error) => notes.push(format!(
                "board shot {n} keeps its clip's sound, but keep_line was refused: {error}"
            )),
        }
    }
    // One dip under every kept stretch (`keptDuck`), with two or more kept layers.
    let layers: Vec<&str> = {
        let mut seen = HashSet::new();
        kept.iter()
            .map(|(id, _, _)| id.as_str())
            .filter(|id| seen.insert(*id))
            .collect()
    };
    let scene = &next.scenes[scene_index];
    if layers.len() >= 2
        && let (Some(music), Some(to)) = (music, dip)
        && scene.layers.iter().any(|l| l.id == music)
    {
        let mut speech = Map::new();
        for (id, from, until) in &kept {
            let Some(layer) = scene.layers.iter().find(|l| &l.id == id) else {
                continue;
            };
            let word = json!({ "text": "line", "start": r3(kino_anim::media_sound_time(layer, *from)), "end": r3(kino_anim::media_sound_time(layer, *until)), "p": 1 });
            let entry = speech
                .entry(id.clone())
                .or_insert_with(|| json!({ "words": [] }));
            if let Some(words) = entry["words"].as_array_mut() {
                words.push(word);
            }
        }
        let duck = json!({ "type": "duck_audio", "sceneId": &scene_id, "layerId": music, "under": layers, "to": to, "speech": speech });
        match apply_operations(&next, &[duck], &OperationContext::default()) {
            Ok(applied) => next = applied.document,
            Err(error) => notes.push(format!(
                "board: one dip under the kept clip sound was not made: {error}"
            )),
        }
    }
    let seconds: f64 = kept.iter().map(|(_, from, to)| to - from).sum();
    if !kept.is_empty() {
        notes.push(format!(
            "board: {} the clip's own sound ({} s, keep_line, subtitle off)",
            if kept.len() == 1 {
                "1 shot keeps".to_string()
            } else {
                format!("{} shots keep", kept.len())
            },
            (seconds * 100.0).round() / 100.0
        ));
    }
    if !kept.is_empty() && ducked {
        let scene = &next.scenes[scene_index];
        let mut names: Vec<String> = Vec::new();
        for (id, _, _) in &kept {
            let name = scene
                .layers
                .iter()
                .find(|l| &l.id == id)
                .map_or(id.clone(), |l| l.name.clone());
            let quoted = serde_json::to_string(&name).unwrap_or_default();
            if !names.contains(&quoted) {
                names.push(quoted);
            }
        }
        notes.push(format!(
            "board: the music keeps the dip it had, none added under the kept clip sound; duck_audio {{layer:\"<music>\", under:[<its voice>, {}]}} dips it under both",
            names.join(", ")
        ));
    }
    (next, notes)
}

/// compose {from:"board"}: the storyboard built in its main scene, one layer per shot in board
/// order, the board's music layer kept where the board placed it. Building again replaces only
/// what it made (board-*); a clip of the board's files that starts at 0 s goes.
async fn build(
    svc: &crate::AgentService,
    doc: &Document,
    records: &[MediaRecord],
    codes: &kino_store::AgentCodes,
    fonts: &FontRegistry,
    brief: Option<&Value>,
) -> Result<Reached, String> {
    let board = saved_board(doc)
        .filter(|b| !shots_of(b).is_empty())
        .ok_or(NO_BOARD)?;
    let shots = shots_of(&board);
    let scene_index = main_scene(doc).ok_or(NO_BOARD)?;
    let scene = &doc.scenes[scene_index];
    let scene_id = scene.id.clone();
    let file_of = |src: &str| {
        records
            .iter()
            .find(|r| source_of(r) == src)
            .map(|r| BuildFile {
                width: extra_num(r, "width"),
                height: extra_num(r, "height"),
                duration: extra_num(r, "duration"),
                image: kind_of(r) == "image",
                cuts: source_cuts_of(r),
            })
    };
    let cues: Vec<Value> = serde_json::to_value(&doc.cues)
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    let fallback_text = derive_text_defaults(
        doc,
        scene_index,
        scene.height,
        brief,
        fonts,
        ShotTextContext::default(),
    );
    let built = build_ops(
        &shots,
        (&scene_id, scene.width, scene.height, scene.duration),
        &file_of,
        &cues,
        &fallback_text,
    );
    if !built.missing.is_empty() {
        let numbers: Vec<String> = built.missing.iter().map(|n| n.to_string()).collect();
        let one = built.missing.len() == 1;
        return Err(format!(
            "shot {} {} kino no longer has: import {} again (project import), or change {} media (edit board), then send compose {{from:\"board\"}} again.",
            numbers.join(", "),
            if one { "names a file" } else { "name files" },
            if one { "it" } else { "them" },
            if one { "that shot's" } else { "those shots'" }
        ));
    }
    let used: HashSet<&str> = shots
        .iter()
        .filter_map(|s| s["media"].as_str())
        .filter(|m| *m != NONE)
        .collect();
    let mut next = doc.clone();
    let layers = &next.scenes[scene_index].layers;
    let own = |name: &str| name.starts_with(BUILT_PREFIX);
    let source: Vec<String> = layers
        .iter()
        .filter(|l| {
            !own(&l.name)
                && matches!(l.layer_type, LayerType::Video | LayerType::Image)
                && used.contains(l.src.as_str())
                && l.media_start <= 0.0
        })
        .map(|l| {
            if l.name.is_empty() {
                l.id.clone()
            } else {
                l.name.clone()
            }
        })
        .collect();
    let mut gone: HashSet<String> = layers
        .iter()
        .filter(|l| {
            own(&l.name)
                || (matches!(l.layer_type, LayerType::Video | LayerType::Image)
                    && used.contains(l.src.as_str())
                    && l.media_start <= 0.0)
        })
        .map(|l| l.id.clone())
        .collect();
    loop {
        let more: Vec<String> = layers
            .iter()
            .filter(|l| {
                !gone.contains(&l.id) && l.parent_id.as_ref().is_some_and(|p| gone.contains(p))
            })
            .map(|l| l.id.clone())
            .collect();
        if more.is_empty() {
            break;
        }
        gone.extend(more);
    }
    next.scenes[scene_index]
        .layers
        .retain(|l| !gone.contains(&l.id));
    next = apply_operations(&next, &built.ops, &OperationContext::default())
        .map_err(|e| format!("compose {{from:\"board\"}} could not build the board: {e} Fix that shot (edit board), then send compose {{from:\"board\"}} again."))?
        .document;
    let mut notes = built.craft_notes.clone();
    let (mut placed, mut unplaced) = (Vec::new(), Vec::new());
    for planned in &built.moves {
        let Some(op) = &planned.op else {
            unplaced.push(unplaced_line(planned));
            continue;
        };
        let (result, shown) = match op {
            Planned::Frame {
                layer,
                rect,
                at,
                dur,
            } => {
                let id = next.scenes[scene_index]
                    .layers
                    .iter()
                    .find(|l| &l.name == layer)
                    .map(|l| l.id.clone())
                    .unwrap_or_default();
                let frame = json!({ "layerId": id, "sceneId": scene_id, "rect": rect, "at": at, "dur": dur });
                let result = crate::frame_op::apply(svc, &next, &frame, Some(fonts))
                    .await
                    .map(|r| (r.document, r.notes));
                (
                    result,
                    json!({ "op": "frame", "layer": layer, "rect": rect, "at": at, "dur": dur }),
                )
            }
            Planned::Move(map) => {
                let mut shown = map.clone();
                shown.remove("type");
                if let Some(l) = shown.remove("layerId") {
                    shown.insert("layer".into(), l);
                }
                let mut shown = Value::Object(shown);
                shown["op"] = json!("move");
                (
                    run_move(svc, &next, map.clone(), &scene_id, codes, fonts),
                    shown,
                )
            }
        };
        match result {
            Ok((document, _)) => {
                next = document;
                placed.push(match &planned.said {
                    Some(said) => format!(
                        "{} (shot {}: {said}; {shown} changes it)",
                        planned.name, planned.n
                    ),
                    None => format!("{} (shot {})", planned.name, planned.n),
                });
            }
            Err(error) => {
                let short: String = error.chars().take(120).collect();
                unplaced.push(format!(
                    "shot {} {}: {short} edit {{ops:[{shown}]}}",
                    planned.n, planned.name
                ));
            }
        }
    }
    notes.extend(entrance_joins(&mut next, scene_index, &shots));
    // A shot's lift: lift_dark on its layer, both for explicit `lift` and automatically for very
    // dark footage (`luma < DARK_LUMA_255`) unless `lift: false` was given.
    let mut lifts: Vec<(Value, Vec<String>)> = Vec::new();
    let mut any_bright_sibling = false;
    for shot in &shots {
        let Some(media) = shot["media"].as_str().filter(|m| *m != NONE) else {
            continue;
        };
        let in_s = shot["in"].as_f64().unwrap_or(0.0);
        let dur = shot["dur"].as_f64().unwrap_or(0.0);
        let speed = shot["speed"].as_f64().unwrap_or(1.0);
        if let Some(rec) = records.iter().find(|r| source_of(r) == media)
            && clip_luma_255(rec, in_s, in_s + dur * speed).is_some_and(|l| l >= DARK_LUMA_255)
        {
            any_bright_sibling = true;
        }
    }
    for shot in &shots {
        let Some(media) = shot["media"].as_str().filter(|m| *m != NONE) else {
            continue;
        };
        if shot.get("lift") == Some(&Value::Bool(false)) {
            continue;
        }
        let explicit_lift = shot.get("lift").filter(|l| !l.is_null());
        let auto_dark = explicit_lift.is_none()
            && records
                .iter()
                .find(|r| source_of(r) == media)
                .and_then(|rec| {
                    let in_s = shot["in"].as_f64().unwrap_or(0.0);
                    let dur = shot["dur"].as_f64().unwrap_or(0.0);
                    let speed = shot["speed"].as_f64().unwrap_or(1.0);
                    clip_luma_255(rec, in_s, in_s + dur * speed)
                })
                .is_some_and(|l| l < DARK_LUMA_255);
        let Some(lift) = explicit_lift
            .cloned()
            .or_else(|| auto_dark.then_some(json!(true)))
        else {
            continue;
        };
        let name = format!("{BUILT_PREFIX}{}", shot["id"].as_str().unwrap_or(""));
        let Some(layer) = next.scenes[scene_index]
            .layers
            .iter()
            .find(|l| l.name == name)
        else {
            continue;
        };
        let key = if lift == Value::Bool(true) {
            if any_bright_sibling {
                Value::Null
            } else {
                json!(AUTO_LIFT_FALLBACK_TARGET)
            }
        } else {
            lift
        };
        match lifts.iter_mut().find(|(k, _)| *k == key) {
            Some((_, ids)) => ids.push(layer.id.clone()),
            None => lifts.push((key, vec![layer.id.clone()])),
        }
    }
    for (target, layer_ids) in lifts {
        let mut op =
            serde_json::json!({ "type": "lift_dark", "sceneId": &scene_id, "layerIds": layer_ids });
        if !target.is_null() {
            op["target"] = target;
        }
        match Box::pin(crate::shot_fix_ops::apply(svc, &next, &op, Some(fonts))).await {
            Ok(lifted) => {
                next = lifted.document;
                notes.extend(lifted.notes);
            }
            Err(error) => {
                let short: String = error.chars().take(120).collect();
                notes.push(format!("shot lift not run: {short}"));
            }
        }
    }
    let music_id = board["music"].as_str().filter(|m| *m != NONE);
    let (kept_doc, kept_notes) = Box::pin(keep_board_sound(
        svc,
        next,
        scene_index,
        &shots,
        music_id,
        brief,
    ))
    .await;
    next = kept_doc;
    notes.extend(kept_notes);
    let built_scene = &next.scenes[scene_index];
    let music = board["music"]
        .as_str()
        .filter(|m| *m != NONE)
        .and_then(|m| built_scene.layers.iter().find(|l| l.id == m));
    let first = shots[0]["cue"].as_f64().unwrap_or(0.0);
    let last = shots.last().map_or(0.0, |s| {
        s["cue"].as_f64().unwrap_or(0.0) + s["dur"].as_f64().unwrap_or(0.0)
    });
    let label = if built_scene.name.is_empty() {
        built_scene.id.clone()
    } else {
        built_scene.name.clone()
    };
    let held = match built.held {
        0 => String::new(),
        1 => ", 1 word held past its shot, drawn above the footage".into(),
        n => format!(", {n} words held past their shot, drawn above the footage"),
    };
    let music_words = match music {
        Some(layer) => format!(
            "music {} kept as the board placed it: song from {} s",
            if layer.name.is_empty() {
                &layer.id
            } else {
                &layer.name
            },
            sec(layer.media_offset)
        ),
        None => "no music (the board has none)".into(),
    };
    notes.insert(
        0,
        format!(
            "compose from board r{}: {} shots in board order ({} footage, {} text cards{held}), {}-{} s in {label}; {music_words}",
            board["rev"].as_u64().unwrap_or(1),
            shots.len(),
            built.footage,
            built.cards,
            sec(first),
            sec(last)
        ),
    );
    if !source.is_empty() {
        let one = source.len() == 1;
        notes.push(format!(
            "removed the source clip{} {} (the board's shots replace {})",
            if one { "" } else { "s" },
            source.join(", "),
            if one { "it" } else { "them" }
        ));
    }
    if !placed.is_empty() {
        notes.push(format!("moves placed: {}", placed.join(", ")));
    }
    for line in unplaced {
        notes.push(format!("move not placed: {line}"));
    }
    Ok(Reached {
        document: next,
        notes,
    })
}

#[cfg(test)]
mod call_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use kino_schema::Rhythm;

    #[test]
    fn a_text_that_is_too_long_says_its_length_and_the_limit() {
        for (field, limit) in [("none", MAX_WHY), ("own", MAX_OWN)] {
            let value = json!({ "kind": "drawn", field: "ab ".repeat(100) + &"x".repeat(100) });
            let said = move_problems(&value, "shots[0].move", &[]).join(" ");
            let want = format!("{field} is 400 characters, limit {limit}");
            assert!(said.contains(&want), "{said}");
        }
    }

    #[test]
    fn a_board_reads_three_digit_colors() {
        let fonts = FontRegistry::with_bundled();
        let codes = kino_store::AgentCodes::default();
        let mut doc = kino_schema::create_document();
        doc.scenes[0].duration = 4.0;
        doc.scenes[0].background = kino_schema::Paint::Solid("#fff".into());
        doc.scenes[0].layers.clear();
        let resolver = RefResolver::new(&doc, &codes);
        let ctx = Ctx {
            records: &[],
            resolver: &resolver,
            fonts: &fonts,
            brief: None,
            repo_root: None,
        };
        let op = json!({ "op": "board", "shots": [
            { "dur": 2.0, "text": "On white", "move": "push" },
            { "dur": 2.0, "move": "push", "text": { "text": "Red", "fill": "#f00",
                "more": [{ "text": "Green", "size": 60, "y": 80, "fill": "#0f0" }] } }
        ] });
        save_board(&mut doc, &op, &ctx, &mut Vec::new()).expect("board");
        let board = saved_board(&doc).expect("board value");
        let shots = shots_of(&board);
        // Dark words on a white scene, and the short colors written out in full.
        assert_eq!(shots[0]["text"]["fill"], json!("#141418"));
        assert_eq!(shots[1]["text"]["fill"], json!("#ff0000"));
        assert_eq!(shots[1]["text"]["more"][0]["fill"], json!("#00ff00"));
    }

    #[test]
    fn minimal_board_shots_compute_sequential_and_rhythm_cues_and_keep_full_shots() {
        let fonts = FontRegistry::with_bundled();
        let records = Vec::new();
        let codes = kino_store::AgentCodes::default();

        // 1. Sequential minimal shots without rhythm (gap-free, non-overlapping).
        let mut doc = kino_schema::create_document();
        doc.name = "Minimal Board".into();
        doc.scenes[0].duration = 6.0;
        doc.scenes[0].layers.clear();
        let resolver = RefResolver::new(&doc, &codes);
        let ctx = Ctx {
            records: &records,
            resolver: &resolver,
            fonts: &fonts,
            brief: None,
            repo_root: None,
        };
        let mut notes = Vec::new();
        let op = json!({
            "op": "board",
            "shots": [
                { "dur": 2.0, "text": "Open", "move": "push" },
                { "dur": 2.0, "text": "Turn", "move": "none" },
                { "dur": 2.0, "text": "End", "move": "the letters are wax and melt off" }
            ]
        });
        save_board(&mut doc, &op, &ctx, &mut notes).expect("minimal sequential board");
        let saved = doc.board.as_ref().expect("saved board");
        assert_eq!(
            saved.shots[2].move_spec,
            Some(kino_schema::BoardMove::Own {
                kind: kino_schema::BoardMoveKind::Type,
                own: "the letters are wax and melt off".into(),
            })
        );
        let own = |value: Value| move_problems(&value, "shot 1 move", &[]).join(" ");
        assert_eq!(
            own(json!({ "kind": "camera", "own": "the floor tilts away" })),
            ""
        );
        assert!(own(json!({ "kind": "camera", "own": "tilt" })).contains("what happens"));
        assert_eq!(
            own(json!({ "kind": "drawn", "own": "a moon is dunked" })),
            ""
        );
        assert!(own(json!({ "kind": "program", "own": "a moon is dunked" })).contains("is drawn"));
        assert!(own(json!({ "kind": "drawn", "name": "push" })).contains("own:"));
        let long = "the floor tilts away ".repeat(8);
        assert_eq!(own(json!({ "kind": "camera", "own": long.trim() })), "");
        // With no text on the shot, or no kind said, the words are of something drawn.
        for said in [
            json!("the moon is dunked in the tea"),
            json!({ "own": "the moon is dunked" }),
        ] {
            let mut other = doc.clone();
            let op = json!({ "op": "board", "shots": [{ "dur": 6.0, "move": said }] });
            save_board(&mut other, &op, &ctx, &mut Vec::new()).expect("a drawn shot");
            let shot = &other.board.as_ref().expect("a board").shots[0];
            assert!(matches!(
                shot.move_spec,
                Some(kino_schema::BoardMove::Own {
                    kind: kino_schema::BoardMoveKind::Drawn,
                    ..
                })
            ));
        }
        let saved = doc.board.as_ref().expect("saved board");
        assert_eq!(saved.music, "none");
        assert_eq!(saved.shots.len(), 3);
        assert_eq!(saved.shots[0].cue, 0.0);
        assert_eq!(saved.shots[0].dur, 2.0);
        assert_eq!(saved.shots[1].cue, 2.0);
        assert_eq!(saved.shots[2].cue, 4.0);
        assert_eq!(saved.shots[0].pacing, kino_schema::BoardPacing::PhraseFlow);
        assert_eq!(saved.shots[0].follow, kino_schema::BoardFollow::None);
        assert_eq!(
            saved.shots[0].crop,
            kino_schema::BoardCrop::Keyword("none".into())
        );
        assert_eq!(
            saved.shots[0].sound,
            kino_schema::BoardSound::None("none".into())
        );

        // 2. Rhythm board: omitted dur snaps onto beat grid; explicit valid dur is preserved.
        let mut rdoc = kino_schema::create_document();
        rdoc.name = "Rhythm Board".into();
        rdoc.rhythm = Some(Rhythm {
            bpm: 120.0, // 0.5s beat period
            offset: 0.0,
        });
        rdoc.scenes[0].duration = 4.0;
        rdoc.scenes[0].layers.clear();
        let rresolver = RefResolver::new(&rdoc, &codes);
        let rctx = Ctx {
            records: &records,
            resolver: &rresolver,
            fonts: &fonts,
            brief: None,
            repo_root: None,
        };
        let rop = json!({
            "op": "board",
            "shots": [
                { "dur": 1.35, "text": "Explicit dur", "move": "drift" },
                { "text": "Auto remaining" }
            ]
        });
        let mut rnotes = Vec::new();
        save_board(&mut rdoc, &rop, &rctx, &mut rnotes).expect("rhythm board");
        let rsaved = rdoc.board.as_ref().expect("saved rhythm board");
        assert_eq!(rsaved.shots[0].cue, 0.0);
        assert_eq!(rsaved.shots[0].dur, 1.35); // explicit valid dur preserved
        assert_eq!(rsaved.shots[1].cue, 1.35);
        assert_eq!(rsaved.shots[1].dur, 2.65); // fills remaining 4.0s with zero gap
        assert_eq!(rsaved.shots[0].pacing, kino_schema::BoardPacing::BeatCut);

        // Omitted dur across 3 shots on 120 BPM snaps internal cut points to the 0.5s beat grid.
        let snap_op = json!({
            "op": "board",
            "shots": [
                { "text": "Beat A" },
                { "text": "Beat B" },
                { "text": "Beat C" }
            ]
        });
        let mut snotes = Vec::new();
        save_board(&mut rdoc, &snap_op, &rctx, &mut snotes).expect("rhythm snap board");
        let ssaved = rdoc.board.as_ref().expect("saved snap board");
        assert_eq!(ssaved.shots[0].cue, 0.0);
        assert_eq!(ssaved.shots[0].dur, 1.5); // 4.0/3 = 1.333 -> snapped 1.5s
        assert_eq!(ssaved.shots[1].cue, 1.5);
        assert_eq!(ssaved.shots[1].dur, 1.5); // 1.5 + 1.25 -> snapped 3.0s
        assert_eq!(ssaved.shots[2].cue, 3.0);
        assert_eq!(ssaved.shots[2].dur, 1.0); // fills remaining 4.0s

        // Invalid negative/zero cue and dur are replaced with valid sequential fallbacks.
        let bad_op = json!({
            "op": "board",
            "shots": [
                { "cue": -1, "dur": 0, "text": "Fix me" },
                { "cue": -5, "dur": -2, "text": "Fix me too" }
            ]
        });
        let mut bnotes = Vec::new();
        save_board(&mut doc, &bad_op, &ctx, &mut bnotes).expect("invalid cue/dur replaced");
        let bsaved = doc.board.as_ref().expect("saved fixed board");
        assert_eq!(bsaved.shots[0].cue, 0.0);
        assert!(bsaved.shots[0].dur > 0.0);
        assert_eq!(bsaved.shots[1].cue, bsaved.shots[0].dur);
        assert!(bsaved.shots[1].dur > 0.0);

        // 3. Full 12-field shot object continues to pass unchanged.
        let full = json!({
            "op": "board",
            "music": "none",
            "shots": [{
                "cue": 0.0,
                "dur": 4.0,
                "pacing": "free",
                "media": "none",
                "in": "none",
                "crop": "none",
                "subject": "none",
                "follow": "none",
                "text": { "text": "Title Card" },
                "sound": "none",
                "move": { "none": "static title" },
                "why": "explicit full shot"
            }]
        });
        let mut fnotes = Vec::new();
        save_board(&mut rdoc, &full, &rctx, &mut fnotes).expect("full shot");
        assert_eq!(
            rdoc.board.as_ref().unwrap().shots[0].pacing,
            kino_schema::BoardPacing::Free
        );
        assert_eq!(
            rdoc.board.as_ref().unwrap().shots[0].why,
            "explicit full shot"
        );
    }

    #[test]
    fn minimal_board_media_shot_defaults_crop_whole_and_follow_steady() {
        let fonts = FontRegistry::with_bundled();
        let mut extra = std::collections::BTreeMap::new();
        extra.insert("width".into(), json!(1920.0));
        extra.insert("height".into(), json!(1080.0));
        extra.insert("duration".into(), json!(10.0));
        let records = vec![MediaRecord {
            id: "clip1".into(),
            src: Some("/api/media/clip1".into()),
            name: Some("skate.mp4".into()),
            mime: Some("video/mp4".into()),
            size: Some(1024),
            project_id: None,
            used_in_projects: None,
            extra,
        }];
        let mut doc = kino_schema::create_document();
        doc.name = "Media Board".into();
        doc.scenes[0].duration = 5.0;
        doc.scenes[0].layers.clear();
        let codes = kino_store::AgentCodes::default();
        let resolver = RefResolver::new(&doc, &codes);
        let ctx = Ctx {
            records: &records,
            resolver: &resolver,
            fonts: &fonts,
            brief: None,
            repo_root: None,
        };
        let op = json!({
            "op": "board",
            "shots": [{ "media": "skate.mp4", "dur": 5.0, "text": "Intro", "follow": "none" }]
        });
        let mut notes = Vec::new();
        save_board(&mut doc, &op, &ctx, &mut notes).expect("minimal media board");
        let shot = &doc.board.as_ref().unwrap().shots[0];
        assert_eq!(shot.media, "/api/media/clip1");
        assert_eq!(shot.in_point, kino_schema::BoardInPoint::Seconds(0.0));
        assert_eq!(shot.crop, kino_schema::BoardCrop::Keyword("whole".into()));
        assert_eq!(shot.follow, kino_schema::BoardFollow::Steady);
        assert_eq!(shot.sound, kino_schema::BoardSound::None("none".into()));
    }

    #[test]
    fn board_converts_percent_text_size_and_applies_top_level_pacing() {
        let fonts = FontRegistry::with_bundled();
        let records = Vec::new();
        let mut doc = kino_schema::create_document();
        doc.scenes[0].width = 1920.0;
        doc.scenes[0].height = 1080.0;
        doc.scenes[0].duration = 5.0;
        doc.scenes[0].layers.clear();
        let codes = kino_store::AgentCodes::default();
        let resolver = RefResolver::new(&doc, &codes);
        let ctx = Ctx {
            records: &records,
            resolver: &resolver,
            fonts: &fonts,
            brief: None,
            repo_root: None,
        };
        let op = json!({
            "op": "board",
            "pacing": "beat_cut",
            "shots": [
                {
                    "dur": 2.5,
                    "text": {
                        "text": "Headline",
                        "size": 9,
                        "more": [{ "text": "Sub", "size": 5, "y": 75 }]
                    }
                },
                {
                    "dur": 2.5,
                    "pacing": "free",
                    "text": { "text": "Big px", "size": 48 }
                }
            ]
        });
        let mut notes = Vec::new();
        save_board(&mut doc, &op, &ctx, &mut notes).expect("board with pacing and % size");
        let saved = doc.board.as_ref().expect("saved board");
        assert_eq!(saved.shots[0].pacing, kino_schema::BoardPacing::BeatCut);
        assert_eq!(saved.shots[1].pacing, kino_schema::BoardPacing::Free);
        let kino_schema::BoardText::Spec(t0) = &saved.shots[0].text else {
            panic!("expected text spec");
        };
        assert!((t0.size - 97.2).abs() < 0.1, "got {}", t0.size);
        let more = t0.more.as_ref().expect("more line");
        assert!((more[0].size - 54.0).abs() < 0.1, "got {}", more[0].size);
        let kino_schema::BoardText::Spec(t1) = &saved.shots[1].text else {
            panic!("expected text spec");
        };
        assert!((t1.size - 48.0).abs() < 0.1, "got {}", t1.size);
    }

    #[test]
    fn resolve_text_size_clamps_tiny_pixel_sizes_on_hd_and_keeps_percent() {
        assert!((resolve_text_size(5.0, 1080.0) - 54.0).abs() < 1e-6);
        assert!((resolve_text_size(22.0, 1080.0) - 32.0).abs() < 1e-6);
        assert!((resolve_text_size(48.0, 1080.0) - 48.0).abs() < 1e-6);
        assert!((resolve_text_size(18.0, 720.0) - 22.0).abs() < 1e-6);
        assert!((resolve_text_size(22.0, 480.0) - 22.0).abs() < 1e-6);
    }

    #[test]
    fn board_op_derives_direction_text_style_slides_source_cuts_auto_lifts_dark_and_zero_hard_defects()
     {
        let fonts = FontRegistry::with_bundled();
        let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("repo root");

        // Media clip with an internal source cut at 5.0s and very dark luma (28/255).
        let dark_clip: MediaRecord = serde_json::from_value(json!({
            "id": "dark-clip.mp4",
            "src": "/api/media/dark-clip.mp4",
            "name": "night_demo.mp4",
            "mime": "video/mp4",
            "width": 1920,
            "height": 1080,
            "duration": 12.0,
            "shots": [
                { "start": 0.0, "end": 5.0, "luma": 0.11 },
                { "start": 5.0, "end": 12.0, "luma": 0.12 }
            ]
        }))
        .expect("dark clip record");
        let song_rec: MediaRecord = serde_json::from_value(json!({
            "id": "track.mp3",
            "src": "/api/media/track.mp3",
            "name": "groove.mp3",
            "mime": "audio/mpeg",
            "duration": 90.0
        }))
        .expect("song record");
        let records = vec![dark_clip, song_rec];

        // 1. Direction specifies Noto Serif 600 dark ink on a light paper canvas at y=76%.
        let brief = json!({
            "fields": { "look_sound": { "text": "warm editorial paper print" } },
            "style": {
                "colors": { "bg": "#F5F2EA", "text": "#18181C" },
                "fonts": {
                    "display": { "family": "Noto Serif", "weight": 600, "size": 68, "y": 76 }
                }
            }
        });
        let mut doc = kino_schema::create_document();
        doc.name = "Editorial Launch".into();
        doc.scenes[0].width = 1920.0;
        doc.scenes[0].height = 1080.0;
        doc.scenes[0].duration = 6.0;
        doc.scenes[0].background = kino_schema::Paint::Solid("#F5F2EA".into());
        doc.scenes[0].layers.clear();
        let codes = kino_store::AgentCodes::default();
        let resolver = RefResolver::new(&doc, &codes);
        let ctx = Ctx {
            records: &records,
            resolver: &resolver,
            fonts: &fonts,
            brief: Some(&brief),
            repo_root: Some(repo_root),
        };
        let op = json!({
            "op": "board",
            "music": "track.mp3",
            "shots": [
                {
                    "dur": 3.0,
                    "media": "night_demo.mp4",
                    "in": 4.85,
                    "text": "Built in daylight",
                    "move": "push"
                },
                {
                    "dur": 3.0,
                    "text": "Ship faster"
                }
            ]
        });
        let mut notes = Vec::new();
        save_board(&mut doc, &op, &ctx, &mut notes).expect("save board");
        let saved = doc.board.as_ref().expect("saved board");
        assert_eq!(saved.shots.len(), 2);

        // (a) Shot 1 `in` slid cleanly past the 5.0s source cut (avoiding 0.15s flash cut).
        let kino_schema::BoardInPoint::Seconds(slid_in) = saved.shots[0].in_point else {
            panic!("expected numeric in point");
        };
        assert!(
            slid_in >= 5.07,
            "expected in to slide past 5.0s source cut, got {slid_in}"
        );
        assert!(
            notes.iter().any(|n| n.contains("auto-slide")),
            "expected compact auto-slide note: {notes:?}"
        );

        // (b) Shot 1 dark footage auto-queued `lift_dark`.
        assert_eq!(
            saved.shots[0].lift,
            Some(kino_schema::BoardLift::Auto(true))
        );
        assert!(
            notes.iter().any(|n| n.contains("auto-lift")),
            "expected compact auto-lift note: {notes:?}"
        );

        // (c) Omitted text styling uses locked direction (Noto Serif 600 #18181C @ y=76%),
        //     NOT Inter 700 #ffffff @ y=20%.
        let kino_schema::BoardText::Spec(t0) = &saved.shots[0].text else {
            panic!("expected text spec on shot 1");
        };
        assert_eq!(t0.family, "Noto Serif");
        assert_eq!(t0.weight, 600);
        assert_eq!(t0.fill, "#18181C");
        assert!((t0.y - 76.0).abs() < 0.1, "got y={}", t0.y);
        assert!((t0.size - 68.0).abs() < 0.1, "got size={}", t0.size);

        // (d) Trimmed music layer automatically gets a tail fade-out animation.
        let song_layer = doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.layer_type == LayerType::Audio)
            .expect("music layer");
        assert!(
            song_layer
                .animations
                .iter()
                .any(|a| a.name() == "Tail Fade"),
            "expected tail fade on trimmed music layer"
        );

        // (e) Even with NO locked brief, omitted text does NOT default to Inter 700 #ffffff @ y=20%
        //     on a light canvas, and first-pass build_ops yields 0 hard defects on kino-quality!
        let mut light_doc = kino_schema::create_document();
        light_doc.id = "first-try-light".into();
        light_doc.scenes[0].width = 1920.0;
        light_doc.scenes[0].height = 1080.0;
        light_doc.scenes[0].duration = 4.0;
        light_doc.scenes[0].background = kino_schema::Paint::Solid("#F5F2EA".into());
        light_doc.scenes[0].layers.clear();
        let lresolver = RefResolver::new(&light_doc, &codes);
        let lctx = Ctx {
            records: &[],
            resolver: &lresolver,
            fonts: &fonts,
            brief: None,
            repo_root: Some(repo_root),
        };
        let mut lnotes = Vec::new();
        save_board(
            &mut light_doc,
            &json!({
                "op": "board",
                "shots": [
                    { "dur": 2.0, "text": "Clean daylight card" },
                    { "dur": 2.0, "text": "Zero hard defects" }
                ]
            }),
            &lctx,
            &mut lnotes,
        )
        .expect("light board save");
        let saved_light = light_doc.board.as_ref().expect("light board");
        let kino_schema::BoardText::Spec(lt0) = &saved_light.shots[0].text else {
            panic!("expected text spec");
        };
        assert_ne!(lt0.family, "Inter", "must not default to Inter");
        assert_eq!(lt0.fill, "#141418", "light canvas must auto-pick dark ink");
        assert!(
            (lt0.y - 50.0).abs() < 0.1,
            "title card should center at y=50%, got {}",
            lt0.y
        );

        // Compose the board into ops and run kino-quality data check: assert 0 hard Error defects!
        let board_val = saved_board(&light_doc).expect("board value");
        let shots_val = shots_of(&board_val);
        let fallback = derive_text_defaults(
            &light_doc,
            0,
            1080.0,
            None,
            &fonts,
            ShotTextContext::default(),
        );
        let built = build_ops(
            &shots_val,
            (&light_doc.scenes[0].id, 1920.0, 1080.0, 4.0),
            &|_| None,
            &[],
            &fallback,
        );
        let built_doc = apply_operations(&light_doc, &built.ops, &OperationContext::default())
            .expect("apply board ops")
            .document;
        let report = kino_quality::check_scene(
            &built_doc,
            &built_doc.scenes[0],
            &kino_quality::CheckOptions::default(),
            &kino_quality::CheckContext {
                fonts: Some(&fonts),
                ..Default::default()
            },
        )
        .expect("quality check");
        assert_eq!(
            report.counts.error, 0,
            "first-pass board build must have 0 hard defects, got findings: {:?}",
            report.findings
        );
    }
}
