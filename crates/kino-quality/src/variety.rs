//! How much one edit repeats itself, as facts for check's answer:
//! never a rule, a finding or a gate. Four measures, read from the saved layers (nothing is
//! rendered):
//!   source breadth   how many sources the footage comes from (a source is a file, or one found
//!                    video that many shot files were cut from), how evenly, the longest run of
//!                    shots from one
//!   reshown stretches shots whose source time overlaps an earlier shot's (crops of one file and
//!                    time count as one footage; two layers of one file on screen at once are one
//!                    shot)
//!   move stacks      the effect, move and animation kinds on each shot (kinds, never values; a
//!                    color grade is one look for the whole video, so it is not a kind)
//!   card styles      text layers by role: face, weight, size band and how they come in
//!
//! A repeat the style bible names (moves, moments) is a declared motif: said so, never counted
//! against the edit. Names sort by their bytes, where the original sorts with `localeCompare`
//! (the same order for kino's lowercase kind and role words).

use std::collections::{BTreeMap, HashMap, HashSet};

use kino_anim::PROGRAM_EFFECT;
use kino_anim::evaluate::hidden_ranges;
use kino_anim::playback::{is_gif_layer, media_playback_range, media_sound_time};
use kino_audio_plan::shown_with_groups;
use kino_blocks::footage_plan::js_num;
use kino_schema::{Animation, EffectAnimation, Layer, LayerRole, LayerType, Scene};
use serde_json::Value;

const EPS: f64 = 1e-3;
/// Starts within this many file seconds are one shot.
const SAME_SHOT: f64 = 0.5;

/// One file over this share of the footage time, one stack over this share of the shots (with at
/// least `MIN_SHOTS` shots), or this many reshown shots: the edit is narrow, and the line offers
/// other material first.
pub const TOP_FILE_SHARE: f64 = 0.4;
pub const TOP_STACK_SHARE: f64 = 0.5;
pub const RESHOWN_SHOTS: usize = 3;
pub const MIN_SHOTS: usize = 6;
/// A kind on this share of the shots or more is on every shot for practical purposes; this many
/// such kinds that no declared move or moment names make the look one stack.
const COMMON_SHARE: f64 = 0.8;
const COMMON_KINDS: usize = 3;
/// Entries listed in the line, so a long edit keeps it short.
const FILES_SHOWN: usize = 2;
const RESHOWN_SHOWN: usize = 2;
const KINDS_SHOWN: usize = 6;
const ROLES_SHOWN: usize = 3;

/// `round(value, 1)`: `Math.round(value * 10) / 10`.
fn round1(value: f64) -> f64 {
    (value * 10.0 + 0.5).floor() / 10.0 + 0.0
}

fn r1(value: f64) -> String {
    js_num(round1(value))
}

/// Where a footage file came from: the found video's id and title, and where the file starts in
/// it (`None`: unknown).
#[derive(Debug, Clone, PartialEq)]
pub struct Origin {
    pub id: String,
    pub title: Option<String>,
    pub offset: Option<f64>,
}

/// One footage shot of a scene (`footageShots`), with its source (`varietyFacts`).
#[derive(Debug, Clone)]
pub struct FootageShot<'a> {
    pub layer: &'a Layer,
    pub index: usize,
    pub src: String,
    pub at: f64,
    pub end: f64,
    pub still: bool,
    pub lo: Option<f64>,
    pub hi: Option<f64>,
    key: String,
    title: Option<String>,
    known: bool,
}

fn layer_on(layer: &Layer) -> bool {
    layer.visible && layer.extra.get("enabled").and_then(Value::as_bool) != Some(false)
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0),
        Some(_) => true,
    }
}

/// The layer's visible stretches of its Play range (a still picture's is the whole scene), less
/// the times its Hide and Show hide it.
fn shown_parts(layer: &Layer, seconds: f64, still: bool) -> Vec<(f64, f64)> {
    let range = if still {
        Some((0.0, seconds))
    } else {
        media_playback_range(layer, seconds).map(|range| (range.start, range.end))
    };
    let Some(range) = range else {
        return Vec::new();
    };
    let mut parts = vec![range];
    for (hide_start, hide_end) in hidden_ranges(&layer.animations, seconds) {
        parts = parts
            .into_iter()
            .flat_map(|(start, end)| [(start, end.min(hide_start)), (start.max(hide_end), end)])
            .filter(|(start, end)| end - start > EPS)
            .collect();
    }
    parts
}

/// Merged length of `[lo, hi]` ranges.
fn union_length(ranges: &[(f64, f64)]) -> f64 {
    let mut sorted: Vec<(f64, f64)> = ranges
        .iter()
        .copied()
        .filter(|(lo, hi)| hi - lo > EPS)
        .collect();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (mut total, mut end) = (0.0, f64::NEG_INFINITY);
    for (lo, hi) in sorted {
        if hi <= end {
            continue;
        }
        total += hi - lo.max(end);
        end = hi;
    }
    total
}

// ---- the kinds on a layer ----

fn family(key: &str) -> &'static str {
    match key {
        "x" | "y" => "place",
        "width" | "height" | "scaleX" | "scaleY" => "size",
        "rotation" | "skewX" => "turn",
        "opacity" => "fade",
        "blur" => "blur",
        "fill" | "stroke" => "color",
        "reveal" => "reveal",
        _ => "other",
    }
}

/// `from[key] !== to[key]`: numbers and words by value, objects and lists never equal (the
/// original compares them by reference), a missing side differs.
fn differs(from: Option<&Value>, to: Option<&Value>) -> bool {
    match (from, to) {
        (None, None) => false,
        (Some(a), Some(b)) => match (a, b) {
            (Value::Object(_) | Value::Array(_), _) | (_, Value::Object(_) | Value::Array(_)) => {
                true
            }
            (Value::Number(x), Value::Number(y)) => x.as_f64() != y.as_f64(),
            _ => a != b,
        },
        _ => true,
    }
}

/// The sorted families an animation's from and to change.
fn families_of(
    from: Option<&BTreeMap<String, Value>>,
    to: Option<&BTreeMap<String, Value>>,
) -> Vec<&'static str> {
    let empty = BTreeMap::new();
    let (from, to) = (from.unwrap_or(&empty), to.unwrap_or(&empty));
    let mut out: Vec<&'static str> = from
        .keys()
        .chain(to.keys())
        .filter(|key| differs(from.get(*key), to.get(*key)))
        .map(|key| family(key))
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Color-grade effects: a grade on every shot of an edit is one deliberate look for the whole
/// video, not a stack of moves, so it is left out of a shot's kinds.
const GRADE_EFFECTS: [&str; 16] = [
    "curves",
    "hue-saturation",
    "levels",
    "lut",
    "color-look",
    "color-grade",
    "color-filter",
    "color-wheels",
    "color-ranges",
    "exposure",
    "white-balance",
    "brightness",
    "contrast",
    "saturation",
    "vibrance",
    "tint",
];

fn is_grade(name: &str) -> bool {
    GRADE_EFFECTS.contains(&name.to_lowercase().replace('_', "-").as_str())
}

/// An effect by name. A program is its own kind, told apart by its code: two programs share
/// nothing but the word.
fn effect_kind(effect: &EffectAnimation) -> String {
    match effect.code.as_deref() {
        Some(code) if effect.effect == PROGRAM_EFFECT => {
            format!("effect:program:{}", &kino_program::code_id(code)[..6])
        }
        _ => format!("effect:{}", effect.effect),
    }
}

/// The kinds of one animation: an effect by name, a move or entrance by each family it changes
/// (`move:size`, `in:fade`); none for a plain Show or Hide or a color grade.
fn animation_kinds(animation: &Animation) -> Vec<String> {
    let families = match animation {
        Animation::Show(_) | Animation::Hide(_) => return Vec::new(),
        Animation::Effect(effect) => {
            return if is_grade(&effect.effect) {
                Vec::new()
            } else {
                vec![effect_kind(effect)]
            };
        }
        Animation::In(timed) | Animation::Out(timed) | Animation::Custom(timed) => {
            families_of(Some(&timed.from), Some(&timed.to))
        }
        _ => Vec::new(),
    };
    let word = match animation {
        Animation::Custom(_) => "move",
        other => other.kind_str(),
    };
    if families.is_empty() {
        return vec![format!("{word}:none")];
    }
    families
        .into_iter()
        .map(|family| format!("{word}:{family}"))
        .collect()
}

/// The sorted kinds on a layer: its animations (effects by name, moves by what they change) and
/// its move (`layerKinds`).
#[must_use]
pub fn layer_kinds(layer: &Layer) -> Vec<String> {
    let mut kinds: Vec<String> = layer.animations.iter().flat_map(animation_kinds).collect();
    if let Some(name) = layer
        .move_ref
        .as_ref()
        .map(|m| m.name.as_str())
        .filter(|n| !n.is_empty())
    {
        kinds.push(format!("set:{name}"));
    }
    kinds.sort();
    kinds.dedup();
    kinds
}

/// Technique tags a kind stands for, so a stack can be set beside the style bible's moves and
/// moments.
fn tags_of(kind: &str) -> Vec<&str> {
    match kind {
        "effect:rgb-shift" => vec!["rgb-split"],
        "effect:zoom-blur" | "effect:directional-blur" | "effect:spin-blur" => vec!["motion-blur"],
        "effect:wiggle" => vec!["shake"],
        "effect:grain" => vec!["grain"],
        "effect:vignette" => vec!["vignette"],
        "effect:glitch" => vec!["glitch-hit"],
        "overlay:rectangle" | "overlay:ellipse" => vec!["flash"],
        _ => kind
            .strip_prefix("set:")
            .map(|name| vec![name])
            .unwrap_or_default(),
    }
}

/// The first second a layer is shown: its first Show, `None` with none (always on screen).
fn shown_from(layer: &Layer) -> Option<f64> {
    layer
        .animations
        .iter()
        .filter_map(|animation| match animation {
            Animation::Show(show) if show.start.is_finite() => Some(show.start),
            _ => None,
        })
        .reduce(f64::min)
}

// ---- text styles ----

fn band_of(share: f64) -> &'static str {
    [(0.045, "caption"), (0.08, "body"), (0.16, "title")]
        .iter()
        .find(|(limit, _)| share < *limit)
        .map_or("display", |(_, band)| band)
}

fn weight_of(value: f64) -> &'static str {
    let weight = if value.is_finite() && value != 0.0 {
        value
    } else {
        400.0
    };
    if weight <= 300.0 {
        "light"
    } else if weight <= 500.0 {
        "regular"
    } else if weight <= 700.0 {
        "bold"
    } else {
        "black"
    }
}

fn role_word(role: Option<LayerRole>) -> Option<&'static str> {
    match role? {
        LayerRole::Headline => Some("headline"),
        LayerRole::Hero => Some("hero"),
        LayerRole::Subhead => Some("subhead"),
        LayerRole::Body => Some("body"),
        LayerRole::Caption => Some("caption"),
        LayerRole::Label => Some("label"),
        LayerRole::Cta => Some("cta"),
        _ => None,
    }
}

/// How a text comes in: its first In or Move, by what it changes, else cut (no entrance).
fn entrance_of(layer: &Layer) -> String {
    let mut timed: Vec<_> = layer
        .animations
        .iter()
        .filter_map(|animation| match animation {
            Animation::In(timed) | Animation::Custom(timed) => Some(timed),
            _ => None,
        })
        .collect();
    timed.sort_by(|a, b| a.start.total_cmp(&b.start));
    let Some(first) = timed.first() else {
        return "cut".to_string();
    };
    let unit = first
        .unit
        .as_ref()
        .and_then(|unit| serde_json::to_value(unit).ok())
        .and_then(|value| value.as_str().map(str::to_string));
    if let Some(unit) = unit.filter(|unit| unit != "layer")
        && first.stagger.is_some_and(|stagger| stagger > 0.0)
    {
        return format!("per-{unit}");
    }
    let families = families_of(Some(&first.from), Some(&first.to));
    if families.is_empty() {
        "none".to_string()
    } else {
        families.join("+")
    }
}

/// The scene's footage shots in time order (twin layers of one file count once): `footageShots`.
/// A clip in a hidden group is none: only a program shows it.
#[must_use]
pub fn footage_shots(scene: &Scene) -> Vec<FootageShot<'_>> {
    let seconds = if scene.duration.is_finite() {
        scene.duration
    } else {
        0.0
    };
    let mut found = Vec::new();
    for (index, layer) in scene.layers.iter().enumerate() {
        let is_image = layer.layer_type == LayerType::Image;
        if (!is_image && layer.layer_type != LayerType::Video)
            || layer.src.is_empty()
            || !layer_on(layer)
            || !shown_with_groups(&scene.layers, layer)
            || truthy(layer.extra.get("cutoutOf"))
        {
            continue;
        }
        // A picture inside a group or marked as a logo or decoration is part of a card, not a
        // footage shot.
        if is_image
            && (layer.parent_id.as_deref().is_some_and(|id| !id.is_empty())
                || matches!(
                    layer.role,
                    Some(
                        LayerRole::Logo | LayerRole::Decor | LayerRole::Background | LayerRole::Ui
                    )
                ))
        {
            continue;
        }
        // A still image shows for the whole scene unless it has Show and Hide; a GIF plays.
        let still = is_image && !(is_gif_layer(layer) && layer.media_duration > 0.0);
        for (start, end) in shown_parts(layer, seconds, still) {
            if end - start <= EPS {
                continue;
            }
            let (lo, hi) = if still {
                (None, None)
            } else {
                let (a, b) = (media_sound_time(layer, start), media_sound_time(layer, end));
                (Some(a.min(b)), Some(a.max(b)))
            };
            found.push(FootageShot {
                layer,
                index,
                src: layer.src.clone(),
                at: start,
                end,
                still,
                lo,
                hi,
                key: layer.src.clone(),
                title: None,
                known: true,
            });
        }
    }
    found.sort_by(|a, b| a.at.total_cmp(&b.at).then(a.index.cmp(&b.index)));
    // Two layers of one file on screen together (a blurred copy behind a sharp one) are one shot.
    let mut shots: Vec<FootageShot<'_>> = Vec::new();
    for shot in found {
        let twin = shots.iter().any(|other| {
            other.src == shot.src
                && other.end.min(shot.end) - other.at.max(shot.at)
                    >= 0.5 * (other.end - other.at).min(shot.end - shot.at)
        });
        if !twin {
            shots.push(shot);
        }
    }
    shots
}

/// Whether an edit added, removed or moved a shot of `scene` (as it `was`, or new): its footage
/// shots' files, times and file starts differ (`shotsChanged`).
#[must_use]
pub fn shots_changed(was: Option<&Scene>, scene: &Scene) -> bool {
    let r3 = |value: f64| (value * 1000.0 + 0.5).floor() / 1000.0;
    let key = |scene: &Scene| -> Vec<(String, u64, u64, Option<u64>)> {
        footage_shots(scene)
            .iter()
            .map(|shot| {
                let lo = (!shot.still).then(|| r3(shot.lo.unwrap_or(0.0)).to_bits());
                (
                    shot.src.clone(),
                    r3(shot.at).to_bits(),
                    r3(shot.end).to_bits(),
                    lo,
                )
            })
            .collect()
    };
    was.map_or_else(Vec::new, key) != key(scene)
}

/// A source's footage time and shots.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceTime {
    pub key: String,
    pub src: String,
    pub title: Option<String>,
    /// Files cut from this source.
    pub files: usize,
    pub shots: usize,
    pub seconds: f64,
    pub share: f64,
}

/// The longest run of consecutive shots from one source.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub src: String,
    pub title: Option<String>,
    pub shots: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Breadth {
    /// Sources, most time first.
    pub files: Vec<SourceTime>,
    pub effective: f64,
    pub run: Run,
}

/// A shot that shows source time an earlier shot showed.
#[derive(Debug, Clone, PartialEq)]
pub struct Reshown {
    pub layer: String,
    pub src: String,
    pub title: Option<String>,
    pub video: bool,
    pub at: f64,
    pub seconds: f64,
    pub from: f64,
    pub still: bool,
    pub lo: Option<f64>,
    pub hi: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ReshownFacts {
    pub shots: usize,
    pub seconds: f64,
    /// Most seconds first.
    pub list: Vec<Reshown>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TopStack {
    pub kinds: Vec<String>,
    pub count: usize,
    pub declared: Vec<String>,
    pub undeclared: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stacks {
    pub distinct: usize,
    pub top: TopStack,
    /// Kinds on `COMMON_SHARE` of the shots or more.
    pub common: Vec<String>,
    pub undeclared_common: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cards {
    pub role: String,
    pub count: usize,
    pub styles: usize,
    pub top_style: String,
    pub top_count: usize,
}

/// The variety facts of a scene (`varietyFacts`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VarietyFacts {
    pub shots: usize,
    /// Sources.
    pub files: usize,
    /// Files.
    pub file_count: usize,
    pub breadth: Option<Breadth>,
    pub reshown: ReshownFacts,
    pub stacks: Option<Stacks>,
    /// Roles with 2 or more texts, most cards first.
    pub cards: Vec<Cards>,
}

/// The variety facts of a scene. `declared`: the style bible's moves and moments, as technique
/// tags (and move names). `origin_of(src)`: the video a file was cut from, or `None`.
#[must_use]
pub fn variety_facts(
    scene: &Scene,
    declared: &[String],
    origin_of: &dyn Fn(&str) -> Option<Origin>,
) -> VarietyFacts {
    // A shot's source: the video it was cut from when `origin_of` knows it, else its file. Clip
    // times then count in the video.
    let shots: Vec<FootageShot<'_>> = footage_shots(scene)
        .into_iter()
        .map(|mut shot| {
            let Some(origin) = origin_of(&shot.src).filter(|origin| !origin.id.is_empty()) else {
                return shot;
            };
            let offset = origin.offset.filter(|offset| offset.is_finite());
            shot.known = shot.still || offset.is_some();
            let shift = if shot.still {
                0.0
            } else {
                offset.unwrap_or(0.0)
            };
            shot.key = format!("origin:{}", origin.id);
            shot.title = origin.title.filter(|title| !title.is_empty());
            shot.lo = shot.lo.map(|lo| lo + shift);
            shot.hi = shot.hi.map(|hi| hi + shift);
            shot
        })
        .collect();
    let known: HashSet<&str> = declared.iter().map(String::as_str).collect();
    let mut facts = VarietyFacts {
        shots: shots.len(),
        ..VarietyFacts::default()
    };

    // 1. Source breadth: time per source (the union of its shots' edit times), share and
    // effective number.
    if let Some(first) = shots.first() {
        struct Entry<'s> {
            key: &'s str,
            src: &'s str,
            title: Option<&'s str>,
            srcs: HashSet<&'s str>,
            times: Vec<(f64, f64)>,
            shots: usize,
        }
        let mut by_file: Vec<Entry<'_>> = Vec::new();
        for shot in &shots {
            let entry = match by_file.iter().position(|entry| entry.key == shot.key) {
                Some(at) => &mut by_file[at],
                None => {
                    by_file.push(Entry {
                        key: &shot.key,
                        src: &shot.src,
                        title: shot.title.as_deref(),
                        srcs: HashSet::new(),
                        times: Vec::new(),
                        shots: 0,
                    });
                    by_file.last_mut().expect("just pushed")
                }
            };
            entry.times.push((shot.at, shot.end));
            entry.shots += 1;
            entry.srcs.insert(&shot.src);
        }
        let mut files: Vec<SourceTime> = by_file
            .iter()
            .map(|entry| SourceTime {
                key: entry.key.to_string(),
                src: entry.src.to_string(),
                title: entry.title.map(str::to_string),
                files: entry.srcs.len(),
                shots: entry.shots,
                seconds: union_length(&entry.times),
                share: 0.0,
            })
            .collect();
        let sum: f64 = files.iter().map(|file| file.seconds).sum();
        let total = if sum == 0.0 || sum.is_nan() { 1.0 } else { sum };
        for file in &mut files {
            file.share = file.seconds / total;
        }
        files.sort_by(|a, b| b.seconds.total_cmp(&a.seconds));
        let titles: HashMap<&str, Option<String>> = files
            .iter()
            .map(|file| (file.key.as_str(), file.title.clone()))
            .collect();
        let mut run = (first.key.clone(), first.src.clone(), first.title.clone(), 0);
        let mut now: (Option<String>, String, Option<String>, usize) =
            (None, String::new(), None, 0);
        for shot in &shots {
            if now.0.as_deref() == Some(shot.key.as_str()) {
                now.3 += 1;
            } else {
                now = (
                    Some(shot.key.clone()),
                    shot.src.clone(),
                    titles.get(shot.key.as_str()).cloned().flatten(),
                    1,
                );
            }
            if now.3 > run.3 {
                run = (
                    now.0.clone().unwrap_or_default(),
                    now.1.clone(),
                    now.2.clone(),
                    now.3,
                );
            }
        }
        facts.files = files.len();
        facts.file_count = shots
            .iter()
            .map(|shot| shot.src.as_str())
            .collect::<HashSet<_>>()
            .len();
        let squares: f64 = files.iter().map(|file| file.share.powi(2)).sum();
        facts.breadth = Some(Breadth {
            files,
            effective: 1.0 / squares,
            run: Run {
                src: run.1,
                title: run.2,
                shots: run.3,
            },
        });
    }

    // 2. Reshown stretches: source time (or the same picture) that an earlier shot already showed.
    for (position, shot) in shots.iter().enumerate() {
        let mut ranges: Vec<(f64, f64)> = Vec::new();
        let mut first: Option<f64> = None;
        for other in &shots[..position] {
            // Another file of the same video counts when both files' places in it are known.
            if other.key != shot.key
                || (other.src != shot.src
                    && (!other.known || !shot.known || shot.still || other.still))
            {
                continue;
            }
            // A picture shown again is the same picture; a clip overlaps by file time. Starts
            // within SAME_SHOT file seconds are one shot, even when the lengths differ a little.
            let overlap = if shot.still {
                Some((0.0, shot.end - shot.at))
            } else {
                match (shot.lo, shot.hi, other.lo, other.hi) {
                    (Some(slo), Some(shi), Some(olo), Some(ohi)) => {
                        let (lo, hi) = (slo.max(olo), shi.min(ohi));
                        if hi - lo > EPS {
                            Some((lo, hi))
                        } else if (slo - olo).abs() <= SAME_SHOT {
                            Some((slo, slo + (shi - slo).min(ohi - olo)))
                        } else {
                            None
                        }
                    }
                    _ => None,
                }
            };
            let Some(overlap) = overlap else {
                continue;
            };
            ranges.push(overlap);
            first.get_or_insert(other.at);
        }
        let seconds = union_length(&ranges);
        if seconds <= EPS {
            continue;
        }
        let name = if shot.layer.name.is_empty() {
            shot.layer.id.clone()
        } else {
            shot.layer.name.clone()
        };
        facts.reshown.list.push(Reshown {
            layer: name,
            src: shot.src.clone(),
            title: shot.title.clone(),
            video: shot.key != shot.src,
            at: shot.at,
            seconds,
            from: first.unwrap_or(0.0),
            still: shot.still,
            lo: (!shot.still).then(|| ranges.iter().map(|r| r.0).fold(f64::INFINITY, f64::min)),
            hi: (!shot.still).then(|| ranges.iter().map(|r| r.1).fold(f64::NEG_INFINITY, f64::max)),
        });
    }
    facts.reshown.shots = facts.reshown.list.len();
    facts.reshown.seconds = facts.reshown.list.iter().map(|entry| entry.seconds).sum();
    facts
        .reshown
        .list
        .sort_by(|a, b| b.seconds.total_cmp(&a.seconds).then(a.at.total_cmp(&b.at)));

    // 3. Move stacks: each shot's layer kinds, and the shapes (a short flat shape that starts on
    // the shot, like a flash) that come with it. Text and groups are the cards' measure.
    if !shots.is_empty() {
        let taken: HashSet<*const Layer> = shots
            .iter()
            .map(|shot| std::ptr::from_ref(shot.layer))
            .collect();
        let mut with_kinds: Vec<(&FootageShot<'_>, Vec<String>)> = shots
            .iter()
            .map(|shot| (shot, layer_kinds(shot.layer)))
            .collect();
        for layer in &scene.layers {
            if taken.contains(&std::ptr::from_ref(layer))
                || layer.parent_id.as_deref().is_some_and(|id| !id.is_empty())
                || !layer.visible
                || !matches!(layer.layer_type, LayerType::Rectangle | LayerType::Ellipse)
            {
                continue;
            }
            let Some(from) = shown_from(layer) else {
                continue;
            };
            if let Some((_, kinds)) = with_kinds
                .iter_mut()
                .rev()
                .find(|(shot, _)| shot.at - 0.03 <= from && from < shot.end)
            {
                let kind = if layer.layer_type == LayerType::Rectangle {
                    "overlay:rectangle"
                } else {
                    "overlay:ellipse"
                };
                if !kinds.iter().any(|k| k == kind) {
                    kinds.push(kind.to_string());
                    kinds.sort();
                }
            }
        }
        let mut stacks: Vec<(String, usize)> = Vec::new();
        for (_, kinds) in &with_kinds {
            let key = if kinds.is_empty() {
                "no animation".to_string()
            } else {
                kinds.join(" + ")
            };
            match stacks.iter_mut().find(|(k, _)| *k == key) {
                Some(entry) => entry.1 += 1,
                None => stacks.push((key, 1)),
            }
        }
        let distinct = stacks.len();
        stacks.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let (top_key, top_count) = stacks.swap_remove(0);
        let top_kinds: Vec<String> = if top_key == "no animation" {
            Vec::new()
        } else {
            top_key.split(" + ").map(str::to_string).collect()
        };
        let is_declared = |kind: &str| tags_of(kind).iter().any(|tag| known.contains(tag));
        let mut counts: Vec<(String, usize)> = Vec::new();
        for (_, kinds) in &with_kinds {
            for kind in kinds {
                match counts.iter_mut().find(|(k, _)| k == kind) {
                    Some(entry) => entry.1 += 1,
                    None => counts.push((kind.clone(), 1)),
                }
            }
        }
        let mut common: Vec<(String, usize)> = counts
            .into_iter()
            .filter(|(_, count)| *count as f64 / shots.len() as f64 >= COMMON_SHARE)
            .collect();
        common.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let common: Vec<String> = common.into_iter().map(|(kind, _)| kind).collect();
        facts.stacks = Some(Stacks {
            distinct,
            top: TopStack {
                declared: top_kinds
                    .iter()
                    .filter(|k| is_declared(k))
                    .cloned()
                    .collect(),
                undeclared: top_kinds
                    .iter()
                    .filter(|k| !is_declared(k))
                    .cloned()
                    .collect(),
                kinds: top_kinds,
                count: top_count,
            },
            undeclared_common: common.iter().filter(|k| !is_declared(k)).cloned().collect(),
            common,
        });
    }

    // 4. Card styles: text layers by role, the share in the commonest style of the role.
    let height = if scene.height.is_finite() && scene.height != 0.0 {
        scene.height
    } else {
        1080.0
    };
    // (role, texts, [(style, texts)]), in first-seen order.
    type RoleStyles = (String, usize, Vec<(String, usize)>);
    let mut by_role: Vec<RoleStyles> = Vec::new();
    for layer in &scene.layers {
        if layer.layer_type != LayerType::Text || !layer.visible || layer.text.trim().is_empty() {
            continue;
        }
        let size = if layer.font_size.is_finite() {
            layer.font_size
        } else {
            0.0
        };
        let band = band_of(size / height);
        let role = role_word(layer.role).unwrap_or(band).to_string();
        let face = layer.font_family.trim();
        let style = format!(
            "{} {} {band}, {} in",
            if face.is_empty() { "default" } else { face },
            weight_of(layer.font_weight),
            entrance_of(layer)
        );
        let at = match by_role.iter().position(|entry| entry.0 == role) {
            Some(at) => at,
            None => {
                by_role.push((role, 0, Vec::new()));
                by_role.len() - 1
            }
        };
        let entry = &mut by_role[at];
        entry.1 += 1;
        match entry.2.iter_mut().find(|(s, _)| *s == style) {
            Some(found) => found.1 += 1,
            None => entry.2.push((style, 1)),
        }
    }
    facts.cards = by_role
        .into_iter()
        .filter(|entry| entry.1 >= 2)
        .map(|(role, count, mut styles)| {
            let distinct = styles.len();
            styles.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            let (top_style, top_count) = styles.swap_remove(0);
            Cards {
                role,
                count,
                styles: distinct,
                top_style,
                top_count,
            }
        })
        .collect();
    facts
        .cards
        .sort_by(|a, b| b.count.cmp(&a.count).then(a.role.cmp(&b.role)));
    facts
}

/// What makes the edit narrow, in words (none when nothing does): the reasons the line offers
/// other material (`varietyNarrow`).
#[must_use]
pub fn variety_narrow(facts: &VarietyFacts) -> Vec<&'static str> {
    let mut reasons = Vec::new();
    let file = facts.breadth.as_ref().and_then(|b| b.files.first());
    if let Some(file) = file {
        if facts.files > 1 && facts.shots >= MIN_SHOTS && file.share > TOP_FILE_SHARE {
            reasons.push("file");
        }
        if facts.files == 1 && facts.shots >= MIN_SHOTS {
            reasons.push("file");
        }
    }
    // The same look is one stack on most shots, or the same few kinds on nearly all of them.
    if let Some(stacks) = &facts.stacks
        && facts.shots >= MIN_SHOTS
        && ((stacks.top.count as f64 / facts.shots as f64 > TOP_STACK_SHARE
            && !stacks.top.undeclared.is_empty())
            || stacks.undeclared_common.len() >= COMMON_KINDS)
    {
        reasons.push("stack");
    }
    if facts.reshown.shots >= RESHOWN_SHOTS {
        reasons.push("reshown");
    }
    reasons
}

fn pct(share: f64) -> String {
    format!("{}%", js_num((share * 100.0 + 0.5).floor()))
}

fn plural(count: usize, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

fn file_range(entry: &Reshown) -> String {
    if entry.still {
        return "the same picture".to_string();
    }
    format!(
        "{} {}-{} s",
        if entry.video { "video" } else { "file" },
        r1(entry.lo.unwrap_or(f64::NAN)),
        r1(entry.hi.unwrap_or(f64::NAN))
    )
}

fn kinds_text(list: &[String]) -> String {
    let shown = list
        .iter()
        .take(KINDS_SHOWN)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if list.len() > KINDS_SHOWN {
        format!("{shown} +{}", list.len() - KINDS_SHOWN)
    } else {
        shown
    }
}

/// A file's last path part (the default `nameOf`).
#[must_use]
pub fn last_part(src: &str) -> String {
    src.rsplit('/').next().unwrap_or(src).to_string()
}

/// The line: `variety: 36 shots from 5 files ... · reshown ... · stacks ... · cards ... · offer
/// ...`, or "" when there are under 2 shots and no card role to speak of (`varietyLine`).
/// `name_of(src)` names a file; `pool`: the labels of unused scanned shots (the offer names them
/// first).
#[must_use]
pub fn variety_line(
    facts: &VarietyFacts,
    name_of: &dyn Fn(&str) -> String,
    pool: &[String],
) -> String {
    if facts.shots < 2 && facts.cards.is_empty() {
        return String::new();
    }
    let mut parts: Vec<String> = Vec::new();
    if let Some(breadth) = facts.breadth.as_ref().filter(|_| facts.shots >= 2) {
        // A source is a video (its title) or a file; shots cut from one video count as one source.
        let label = |title: &Option<String>, src: &str| {
            title
                .as_ref()
                .filter(|t| !t.is_empty())
                .cloned()
                .unwrap_or_else(|| name_of(src))
        };
        let merged = facts.file_count > facts.files;
        let top = breadth
            .files
            .iter()
            .take(FILES_SHOWN)
            .map(|file| {
                format!(
                    "{} {}, {}",
                    label(&file.title, &file.src),
                    plural(file.shots, "shot"),
                    pct(file.share)
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let cut = if merged {
            format!(
                "{}{}; ",
                plural(facts.file_count, "file"),
                if facts.files == 1 {
                    " all cut from one video"
                } else {
                    ", some cut from the same video"
                }
            )
        } else {
            String::new()
        };
        parts.push(format!(
            "{} from {} ({cut}{} effective; longest run {} from {}; most time: {top})",
            plural(facts.shots, "shot"),
            plural(facts.files, if merged { "source" } else { "file" }),
            r1(breadth.effective),
            breadth.run.shots,
            label(&breadth.run.title, &breadth.run.src)
        ));
        let reshown = &facts.reshown;
        parts.push(if reshown.shots > 0 {
            let listed = reshown
                .list
                .iter()
                .take(RESHOWN_SHOWN)
                .map(|entry| {
                    format!(
                        "{} repeats {} s of {}, {}, first shown at {} s",
                        entry.layer,
                        r1(entry.seconds),
                        label(&entry.title, &entry.src),
                        file_range(entry),
                        r1(entry.from)
                    )
                })
                .collect::<Vec<_>>()
                .join("; ");
            let more = if reshown.shots > RESHOWN_SHOWN {
                format!("; +{} more", reshown.shots - RESHOWN_SHOWN)
            } else {
                String::new()
            };
            format!(
                "reshown: {} show {} s again ({listed}{more})",
                plural(reshown.shots, "shot"),
                r1(reshown.seconds)
            )
        } else {
            "reshown: none".to_string()
        });
    }
    if let Some(stacks) = &facts.stacks {
        let top = &stacks.top;
        let motif = if top.declared.is_empty() {
            "no declared motif".to_string()
        } else {
            format!(
                "declared motif: {}{}",
                kinds_text(&top.declared),
                if top.undeclared.is_empty() {
                    String::new()
                } else {
                    format!("; not declared: {}", kinds_text(&top.undeclared))
                }
            )
        };
        let common = if stacks.common.is_empty() {
            String::new()
        } else {
            format!(
                "; on {}+ of shots: {}",
                pct(COMMON_SHARE),
                kinds_text(&stacks.common)
            )
        };
        parts.push(format!(
            "stacks: {}, the commonest on {} of {} shots ({}; {motif}){common}",
            plural(stacks.distinct, "distinct stack"),
            top.count,
            facts.shots,
            if top.kinds.is_empty() {
                "no animation".to_string()
            } else {
                kinds_text(&top.kinds)
            }
        ));
    }
    if !facts.cards.is_empty() {
        let cards = facts
            .cards
            .iter()
            .take(ROLES_SHOWN)
            .map(|card| {
                format!(
                    "{} {} texts, {} ({} of {} in {})",
                    card.role,
                    card.count,
                    plural(card.styles, "style"),
                    card.top_count,
                    card.count,
                    card.top_style
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        parts.push(format!("cards: {cards}"));
    }
    let narrow = variety_narrow(facts);
    if !narrow.is_empty() {
        let other: Vec<&str> = pool.iter().take(3).map(String::as_str).collect();
        let one_video = facts.files == 1 && facts.file_count > 1;
        let offer = if one_video {
            let title = facts
                .breadth
                .as_ref()
                .and_then(|b| b.files.first())
                .and_then(|file| file.title.as_deref())
                .filter(|title| !title.is_empty())
                .map(|title| format!(" ({title})"))
                .unwrap_or_default();
            let unused = if other.is_empty() {
                String::new()
            } else {
                format!("; unused scanned shots: {}", other.join(", "))
            };
            format!(
                "every shot comes from one video{title}: notes {{action:\"needs\"}} asks for other footage, and library {{topic:\"footage\", search}} finds other sources{unused}"
            )
        } else if !other.is_empty() {
            format!(
                "unused scanned shots to try first: {} (look {{mode:\"source\"}} shows one)",
                other.join(", ")
            )
        } else {
            "no other scanned material: notes {action:\"needs\"} asks for more footage".to_string()
        };
        let moves = if narrow.contains(&"stack") {
            "; library {topic:\"moves\"} lists other moves for the shots that share a stack"
        } else {
            ""
        };
        parts.push(format!("offer (advice, never a gate): {offer}{moves}"));
    }
    format!("variety: {}", parts.join(" · "))
}
