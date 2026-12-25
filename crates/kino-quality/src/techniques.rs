//! Technique vocabulary and detector.
//!
//! Detects transitions, camera moves, type entrances & kinetic type, textures, set pieces,
//! rhythm pulses/kicks/holds, and recorded scene moves from a `CheckView` without pixel rendering.

use kino_schema::LayerType;
use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::check_view::{
    CheckView, MotionGroup, ViewItem, area, box_at, max_opacity, overlap_area, sec,
};
use crate::types::ViewEffect;

/// One technique definition in the shared vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TechniqueSpec {
    pub tag: &'static str,
    pub group: &'static str,
    pub line: &'static str,
    pub fits: &'static str,
    pub detect: bool,
    pub deal: bool,
}

pub const TECHNIQUE_GROUPS: &[&str] = &[
    "transition",
    "camera",
    "type",
    "texture",
    "set-piece",
    "rhythm",
];

pub const LOUD_TAGS: &[&str] = &["flash", "glitch-hit", "shake", "rgb-split"];
pub const PLAIN_TAGS: &[&str] = &["cut", "type-cut", "hold"];
pub const CUT_TIMING_TAGS: &[&str] = &["beat-cut", "syncopated"];

const fn tech(
    tag: &'static str,
    group: &'static str,
    line: &'static str,
    fits: &'static str,
    detect: bool,
    deal: bool,
) -> TechniqueSpec {
    TechniqueSpec {
        tag,
        group,
        line,
        fits,
        detect,
        deal,
    }
}

/// Complete vocabulary of all 59 craft techniques.
pub const TECHNIQUES: &[TechniqueSpec] = &[
    // Transitions (11)
    tech(
        "cut",
        "transition",
        "the picture changes from one frame to the next",
        "action, speech and music that drive the change",
        true,
        true,
    ),
    tech(
        "match-cut",
        "transition",
        "a cut that joins two shots by a shared shape, place or motion",
        "two shots with a common shape or movement",
        false,
        true,
    ),
    tech(
        "dissolve",
        "transition",
        "two full-frame pictures cross, one fading in over the other",
        "screen recordings, time passing, a calm or dreamy tone",
        true,
        true,
    ),
    tech(
        "fade-black",
        "transition",
        "the picture fades to dark, then the next fades up",
        "the end of a chapter, a pause before the reveal",
        true,
        true,
    ),
    tech(
        "blur-through",
        "transition",
        "the picture blurs out and the next blurs in",
        "soft changes inside one place or one idea",
        true,
        true,
    ),
    tech(
        "zoom-through",
        "transition",
        "a fast large zoom into the picture carries into the next shot",
        "energy, going inside a screen or an object",
        true,
        true,
    ),
    tech(
        "whip-pan",
        "transition",
        "a fast slide of the whole picture with motion blur into the next shot",
        "fast pace, moving between places",
        true,
        true,
    ),
    tech(
        "mask-wipe",
        "transition",
        "the next picture is revealed through a moving edge or shape",
        "graphic, designed edits; a shape that leads the eye",
        true,
        true,
    ),
    tech(
        "glitch-hit",
        "transition",
        "a short digital glitch on a change or an entrance",
        "tech, noise, a hard accent",
        true,
        false,
    ),
    tech(
        "flash",
        "transition",
        "a short bright frame on the change",
        "a hit in the music, a photo flash, impact",
        true,
        false,
    ),
    tech(
        "push-transition",
        "transition",
        "the old picture is pushed off as the new one slides in",
        "slides, lists, phone screens, things in a row",
        true,
        true,
    ),
    // Camera (8)
    tech(
        "slow-push",
        "camera",
        "a slow zoom in (or out) on a large picture over seconds",
        "holding on a picture or a line without it feeling still",
        true,
        true,
    ),
    tech(
        "drift",
        "camera",
        "a slow sideways or vertical move of a large picture",
        "calm stretches, a still image that should feel alive",
        true,
        true,
    ),
    tech(
        "parallax",
        "camera",
        "layers at different depths move at different speeds",
        "depth from flat material: cutouts, type over footage",
        true,
        true,
    ),
    tech(
        "orbit-3d",
        "camera",
        "the picture turns in 3D space",
        "showing a device or a card from another side",
        true,
        true,
    ),
    tech(
        "speed-ramp",
        "camera",
        "footage speeds up or slows down within a shot",
        "action, skating, a moment to stretch",
        true,
        true,
    ),
    tech(
        "freeze-frame",
        "camera",
        "footage stops on one frame",
        "a moment to point at, a name or a punchline",
        true,
        true,
    ),
    tech(
        "shake",
        "camera",
        "the picture shakes or wiggles",
        "impact, bass hits, handheld energy",
        true,
        false,
    ),
    tech(
        "punch-in",
        "camera",
        "the frame jumps or snaps closer on a moment",
        "a hit, a reaction, a line that lands",
        true,
        true,
    ),
    // Type (13)
    tech(
        "type-cut",
        "type",
        "text appears at once, with no entrance",
        "speech-led and plain edits; text that follows the cut",
        true,
        true,
    ),
    tech(
        "type-fade",
        "type",
        "text fades in",
        "quiet, elegant moments",
        true,
        true,
    ),
    tech(
        "type-slide",
        "type",
        "text slides in from a side",
        "lists, steps, labels",
        true,
        true,
    ),
    tech(
        "type-pop",
        "type",
        "text grows or pops in, often with a small overshoot",
        "playful, punchy beats",
        true,
        true,
    ),
    tech(
        "type-words",
        "type",
        "text is revealed word by word",
        "captions read in time with the voice, lowercase captions",
        true,
        true,
    ),
    tech(
        "type-letters",
        "type",
        "text is revealed letter by letter",
        "titles, typing, a name",
        true,
        true,
    ),
    tech(
        "type-mask-rise",
        "type",
        "text rises into view from behind an edge",
        "editorial titles, clean reveals",
        true,
        true,
    ),
    tech(
        "type-blur-in",
        "type",
        "text comes into focus from a blur",
        "only when a reference shows it; it reads as generic otherwise",
        true,
        false,
    ),
    tech(
        "type-giant",
        "type",
        "oversized type that fills most of the frame",
        "one word that is the whole message; pushing through type",
        true,
        true,
    ),
    tech(
        "type-counter",
        "type",
        "a number counts up or down",
        "stats, prices, time",
        true,
        true,
    ),
    tech(
        "type-swap",
        "type",
        "one text changes into another in place",
        "a word that changes its meaning, lists in one place",
        true,
        true,
    ),
    tech(
        "accent-hit",
        "type",
        "one word or shape flashes to an accent color with a glow and settles back",
        "the word that matters, a verb as it is said, a status turning on",
        true,
        true,
    ),
    tech(
        "type-kinetic",
        "type",
        "text keeps moving after it arrives (turns, scales, travels)",
        "music-led edits, lyrics, energy",
        true,
        true,
    ),
    // Texture (9)
    tech(
        "speed-lines",
        "texture",
        "streaks that show fast movement, or lines pointing in at a hit",
        "speed, an impact, a reaction, a phone flying in",
        true,
        true,
    ),
    tech(
        "particles",
        "texture",
        "particles: dust, snow, sparks, embers, rain, bokeh, fog",
        "atmosphere, weather, celebration",
        true,
        true,
    ),
    tech(
        "rgb-split",
        "texture",
        "the color channels pull apart",
        "tech, noise, a glitchy accent",
        true,
        false,
    ),
    tech(
        "light-sweep",
        "texture",
        "light passes over the picture (rays, flare, leaks)",
        "a reveal, warmth, a product shine",
        true,
        true,
    ),
    tech(
        "grain",
        "texture",
        "film grain or noise over the picture",
        "film look, analog warmth",
        true,
        true,
    ),
    tech(
        "vignette",
        "texture",
        "the picture darkens toward its edges and corners",
        "film look, pulling the eye to the middle",
        true,
        true,
    ),
    tech(
        "gpu-program",
        "texture",
        "a GPU program written for this edit draws, bends, scatters or grows the picture",
        "a look no listed effect gives: a simulation, an odd transition, letters made of something",
        true,
        false,
    ),
    tech(
        "depth-blur",
        "texture",
        "a blurred full-frame picture behind sharp layers",
        "floating clips or text in front of a scene",
        true,
        true,
    ),
    tech(
        "motion-blur",
        "texture",
        "a directional, zoom or spin blur on something that moves",
        "fast moves that should feel physical",
        true,
        true,
    ),
    // Set pieces (12)
    tech(
        "tile-ring",
        "set-piece",
        "one clip breaks into a turning ring of tiles",
        "a hero moment for one clip",
        true,
        true,
    ),
    tech(
        "clip-field",
        "set-piece",
        "a 3D field of floating clips with depth blur",
        "many clips at once: a product's range, a community",
        false,
        true,
    ),
    tech(
        "draw-on",
        "set-piece",
        "a line, outline or route draws itself on along its stroke",
        "underlines, circled numbers, map routes, diagrams, signatures",
        true,
        true,
    ),
    tech(
        "swipe-cards",
        "set-piece",
        "cards swipe past like a phone UI",
        "apps, choices, lists",
        true,
        true,
    ),
    tech(
        "logo-match-move",
        "set-piece",
        "the logo flies into a place in a screenshot or scene",
        "ending on the product in use",
        true,
        true,
    ),
    tech(
        "status-line",
        "set-piece",
        "a persistent icon with a live status line ('is speaking...')",
        "assistants, live apps",
        true,
        true,
    ),
    tech(
        "split-screen",
        "set-piece",
        "two or more clips side by side",
        "comparisons, before and after, two places at once",
        true,
        true,
    ),
    tech(
        "device-in-scene",
        "set-piece",
        "a device mockup placed in the scene with the footage",
        "apps shown in real life",
        false,
        true,
    ),
    tech(
        "ui-build",
        "set-piece",
        "the parts of a real screenshot come in one by one, each resolving from a blur",
        "an app panel, list or table built up row by row",
        true,
        true,
    ),
    tech(
        "screen-zoom",
        "set-piece",
        "a zoom into a screen recording to one detail",
        "UI details, a button, a number",
        true,
        true,
    ),
    tech(
        "cursor",
        "set-piece",
        "a pointer glides to a real button in the product and clicks it, or drags a card",
        "showing what a person does in the app",
        true,
        true,
    ),
    tech(
        "type-behind",
        "set-piece",
        "a word stands behind a person cut out of the footage",
        "one word that names the moment, once or twice",
        true,
        false,
    ),
    // Rhythm (6)
    tech(
        "beat-cut",
        "rhythm",
        "a cut on the beat",
        "music-led edits",
        true,
        true,
    ),
    tech(
        "beat-kick",
        "rhythm",
        "a small scale pulse on the beat",
        "a bass hit worth feeling, used now and then",
        true,
        true,
    ),
    tech(
        "syncopated",
        "rhythm",
        "cuts or accents placed between beats on purpose",
        "variety in music-led edits",
        true,
        true,
    ),
    tech(
        "roll",
        "rhythm",
        "a run of words, pictures or clips in one place that speeds up and lands on one",
        "a list that builds to the product's name; a montage into the payoff",
        true,
        true,
    ),
    tech(
        "hold",
        "rhythm",
        "a long still moment with nothing changing",
        "letting something land; contrast after a fast run",
        true,
        true,
    ),
    tech(
        "hue-cycle",
        "rhythm",
        "one shot changes to a new color on each beat",
        "a hype section of a music edit, a held or repeated shot",
        true,
        false,
    ),
];

pub fn technique_of(tag: &str) -> Option<&'static TechniqueSpec> {
    TECHNIQUES.iter().find(|t| t.tag == tag)
}

pub fn is_technique(tag: &str) -> bool {
    technique_of(tag).is_some()
}

pub fn text_preset_tag(preset: &str) -> Option<&'static str> {
    match preset {
        "fade" => Some("type-fade"),
        "appear" => Some("type-cut"),
        "slide" => Some("type-slide"),
        "grow" => Some("type-pop"),
        "mask" | "wipe" => Some("type-mask-rise"),
        "blur" | "blur-slide" => Some("type-blur-in"),
        _ => None,
    }
}

/// One detected use of a technique (`techniquesUsed`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TechniqueUse {
    pub at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strength: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<f64>,
    #[serde(default)]
    pub join: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cue: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub move_id: Option<String>,
}

/// One detected plate change (`plateChanges`).
#[derive(Debug, Clone, PartialEq)]
pub struct PlateChange {
    pub index: usize,
    pub at: f64,
    pub from: String,
    pub to: String,
}

/// One classified transition at a plate change (`transitions`).
#[derive(Debug, Clone, PartialEq)]
pub struct ShotTransition {
    pub at: f64,
    pub tag: Option<&'static str>,
    pub item_id: String,
    pub from: String,
}

/// One detected text entrance (`textEntrances`).
#[derive(Debug, Clone, PartialEq)]
pub struct TextEntrance {
    pub item_id: String,
    pub at: f64,
    pub tag: Option<&'static str>,
}

/// One detected scale pulse (`pulses` / `punches`).
#[derive(Debug, Clone, PartialEq)]
pub struct ScalePulse {
    pub at: f64,
    pub peak: f64,
    pub amount: f64,
    pub item_id: String,
}

const PARTICLE_KEYS: &[&str] = &[
    "snow",
    "rain",
    "dust",
    "sparks",
    "embers",
    "confetti",
    "bokeh",
    "fog",
    "explosion",
    "fire",
    "smoke",
    "stars",
    "fireflies",
    "bubbles",
    "ash",
    "petals",
];
const LIGHT_KEYS: &[&str] = &["light-leaks", "light-rays", "lens-flare", "film-burn"];
const LINE_KEYS: &[&str] = &["speed-lines", "impact-lines"];
const MOTION_BLUR_KEYS: &[&str] = &["directional-blur", "zoom-blur", "spin-blur"];

pub fn judder_blur_id(layer_id: &str, start: f64) -> String {
    format!("{layer_id}.motion-blur-{}", (start * 100.0).round() as i64)
}

fn is_judder_blur(effect: &ViewEffect) -> bool {
    let Some(id) = &effect.animation_id else {
        return false;
    };
    id.contains(".motion-blur-")
}

/// Full-frame plates (videos, images, opaque full-frame shapes excluding scene background).
pub fn plates(view: &CheckView) -> Vec<&ViewItem> {
    view.items
        .iter()
        .filter(|item| {
            !item.is_mask
                && !matches!(item.kind, LayerType::Text | LayerType::Group)
                && !item.source.scene_background
                && (matches!(item.kind, LayerType::Video | LayerType::Image) || item.opaque)
                && view.covers_frame(item)
        })
        .collect()
}

pub fn background_luma(view: &CheckView, index: usize) -> f64 {
    if let Some(bg) = view.items.iter().find(|i| i.source.scene_background) {
        let l = bg.samples.luma[index] as f64;
        if l.is_finite() && bg.samples.opacity[index] > 0.05 {
            return l;
        }
    }
    0.0
}

pub fn covered_at(view: &CheckView, item: &ViewItem, index: usize) -> bool {
    let chain = view.chain_of(item);
    plates(view).into_iter().any(|plate| {
        plate.z > item.z
            && (plate.samples.opacity[index] as f64) * plate.paint_alpha.unwrap_or(1.0) >= 0.9
            && !chain.iter().any(|c| c.id == plate.id)
            // A part cut out of a layer leaves the rest of it in sight.
            && plate.cutout_of.as_ref() != Some(&item.id)
            && !crate::programs::see_through(view, plate, index)
    })
}

fn top_plate<'a>(plate_list: &[&'a ViewItem], index: usize) -> Option<&'a ViewItem> {
    let mut top: Option<&'a ViewItem> = None;
    for &item in plate_list {
        if item.samples.opacity[index] >= 0.9 && top.is_none_or(|t| item.z > t.z) {
            top = Some(item);
        }
    }
    top
}

fn scan_plate_changes(view: &CheckView, merge_within: f64) -> Vec<PlateChange> {
    let plate_list = plates(view);
    if plate_list.is_empty() || view.times.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<PlateChange> = Vec::new();
    let mut previous = top_plate(&plate_list, 0);
    for (idx, &t) in view.times.iter().enumerate().skip(1) {
        let current = top_plate(&plate_list, idx);
        if current.map(|c| c.id.as_str()) == previous.map(|p| p.id.as_str()) {
            continue;
        }
        if let (Some(cur), Some(prev)) = (current, previous) {
            if let Some(last) = found.last_mut()
                && t - last.at < merge_within
            {
                last.to = cur.id.clone();
                previous = current;
                continue;
            }
            found.push(PlateChange {
                index: idx,
                at: t,
                from: prev.id.clone(),
                to: cur.id.clone(),
            });
        }
        if current.is_some() {
            previous = current;
        }
    }
    found
}

pub fn plate_changes(view: &CheckView) -> Vec<PlateChange> {
    scan_plate_changes(view, 0.3)
}

pub fn all_plate_changes(view: &CheckView) -> Vec<PlateChange> {
    scan_plate_changes(view, 0.0)
}

fn scale_change(item: &ViewItem, from: usize, to: usize, falling: bool) -> f64 {
    let mut shown = Vec::new();
    for i in from..=to {
        if item.samples.opacity[i] > 0.05 {
            shown.push(item.samples.scale[i] as f64);
        }
    }
    if shown.len() < 2 {
        return 1.0;
    }
    if !falling {
        let peak = shown.iter().copied().fold(0.0_f64, f64::max);
        return peak / shown[0].max(1e-6);
    }
    let mut end = 1usize;
    while end < shown.len() && shown[end] <= shown[end - 1] + 1e-4 {
        end += 1;
    }
    let low = shown[..end].iter().copied().fold(f64::INFINITY, f64::min);
    shown[0] / low.max(1e-6)
}

fn fastest_speed(view: &CheckView, item: &ViewItem, from: usize, to: usize) -> f64 {
    let mut fastest = 0.0_f64;
    for i in from..=to {
        if item.samples.opacity[i] > 0.05 {
            fastest = fastest.max(view.speed_at(item, i));
        }
    }
    fastest
}

fn travel_x(item: &ViewItem, from: usize, to: usize) -> i32 {
    let moved = ((item.samples.x0[to] + item.samples.x1[to])
        - (item.samples.x0[from] + item.samples.x1[from])) as f64
        * 0.5;
    if moved.abs() < 1.0 {
        0
    } else if moved > 0.0 {
        1
    } else {
        -1
    }
}

fn preset_of_motion<'a>(view: &'a CheckView, m: &MotionGroup) -> Option<&'a str> {
    m.tween_indices
        .iter()
        .find_map(|&i| view.tweens[i].preset.as_deref())
}

fn keys_of_motion<'a>(view: &'a CheckView, m: &MotionGroup) -> HashSet<&'a str> {
    m.tween_indices
        .iter()
        .flat_map(|&i| view.tweens[i].keys.iter().map(String::as_str))
        .collect()
}

fn motions_near<'a>(
    view: &CheckView,
    all_motions: &'a [MotionGroup],
    item: &ViewItem,
    start: f64,
    end: f64,
) -> Vec<&'a MotionGroup> {
    let ids: HashSet<&str> = view
        .chain_of(item)
        .into_iter()
        .map(|e| e.id.as_str())
        .collect();
    all_motions
        .iter()
        .filter(|m| ids.contains(m.item_id.as_str()) && m.start <= end && m.end >= start)
        .collect()
}

fn dark_under(view: &CheckView, change: &PlateChange, plate_list: &[&ViewItem]) -> bool {
    let Some(a) = view.item_by_id(&change.from) else {
        return false;
    };
    let Some(b) = view.item_by_id(&change.to) else {
        return false;
    };
    let lowest = a.z.min(b.z);
    let idx = view.frame_at(change.at);
    let under = plate_list
        .iter()
        .copied()
        .filter(|p| p.z < lowest && p.samples.opacity[idx] >= 0.5)
        .max_by_key(|p| p.z);
    if let Some(u) = under {
        let l = u.samples.luma[idx] as f64;
        l.is_finite() && l <= 0.15
    } else {
        background_luma(view, idx) <= 0.15
    }
}

fn flash_near(view: &CheckView, plate_list: &[&ViewItem], time: f64) -> bool {
    let from = view.frame_at(time - 0.3);
    let to = view.frame_at(time + 0.3);
    plate_list.iter().any(|item| {
        for idx in from..=to {
            if item.samples.opacity[idx] >= 0.5 && item.samples.luma[idx] >= 0.85 {
                let mut len = 0usize;
                while idx + len < view.times.len() && item.samples.opacity[idx + len] >= 0.5 {
                    len += 1;
                }
                return len as f64 / view.fps <= 0.35;
            }
        }
        false
    })
}

pub fn transitions(view: &CheckView) -> Vec<ShotTransition> {
    let all_motions = view.motions();
    let plate_list = plates(view);
    plate_changes(view)
        .into_iter()
        .map(|change| {
            let tag = transition_at(view, &change, &all_motions, &plate_list);
            ShotTransition {
                at: change.at,
                tag,
                item_id: change.to,
                from: change.from,
            }
        })
        .collect()
}

fn transition_at(
    view: &CheckView,
    change: &PlateChange,
    all_motions: &[MotionGroup],
    plate_list: &[&ViewItem],
) -> Option<&'static str> {
    let a = view.item_by_id(&change.from)?;
    let b = view.item_by_id(&change.to)?;
    let s = view.scale_of();
    let near = (
        view.frame_at(change.at - 0.8),
        view.frame_at(change.at + 0.8),
    );
    let before = (view.frame_at(change.at - 0.8), view.frame_at(change.at));
    let after = (view.frame_at(change.at), view.frame_at(change.at + 0.8));

    let mut ids: HashSet<&str> = HashSet::new();
    for e in view.chain_of(a).into_iter().chain(view.chain_of(b)) {
        ids.insert(e.id.as_str());
    }
    let mut near_motions = motions_near(view, all_motions, a, change.at - 0.8, change.at + 0.1);
    near_motions.extend(motions_near(
        view,
        all_motions,
        b,
        change.at - 0.1,
        change.at + 0.8,
    ));

    if near_motions
        .iter()
        .any(|m| preset_of_motion(view, m) == Some("glitch"))
    {
        return Some("glitch-hit");
    }
    // The camera's own travel grows and pans what stands in its place: that is no transition.
    if a.in_room || b.in_room {
        return None;
    }
    if scale_change(a, before.0, before.1, false) >= 1.25
        || scale_change(b, after.0, after.1, true) >= 1.25
    {
        return Some("zoom-through");
    }
    let fast_a = fastest_speed(view, a, before.0, before.1);
    let fast_b = fastest_speed(view, b, after.0, after.1);
    let blurred = view.effects.iter().any(|ef| {
        ids.contains(ef.item_id.as_str())
            && ef.effect == "directional-blur"
            && ef.start <= change.at + 0.6
            && ef.end >= change.at - 0.6
            && !is_judder_blur(ef)
    });
    if fast_a >= 0.3
        && fast_b >= 0.3
        && travel_x(a, before.0, before.1) != 0
        && travel_x(a, before.0, before.1) == travel_x(b, after.0, after.1)
    {
        return Some(if blurred {
            "whip-pan"
        } else {
            "push-transition"
        });
    }
    if fast_a.max(fast_b) >= 1.0 && (blurred || fast_a.max(fast_b) >= 2.5) {
        return Some("whip-pan");
    }
    if near_motions.iter().any(|m| {
        matches!(preset_of_motion(view, m), Some("wipe" | "mask"))
            || keys_of_motion(view, m).contains("reveal")
    }) {
        return Some("mask-wipe");
    }
    for cid in &b.clip_ids {
        if let Some(mask) = view.item_by_id(cid)
            && mask.is_mask
            && !motions_near(view, all_motions, mask, change.at - 0.3, change.at + 0.8).is_empty()
        {
            return Some("mask-wipe");
        }
    }
    let blur_at = |item: &ViewItem, idx: usize| (item.samples.blur[idx] as f64).max(item.blur);
    let peak_blur = |item: &ViewItem, range: (usize, usize)| {
        (range.0..=range.1)
            .filter(|&i| item.samples.opacity[i] > 0.05)
            .map(|i| blur_at(item, i))
            .fold(0.0_f64, f64::max)
    };
    let rest_blur = blur_at(a, before.0).max(blur_at(b, after.1));
    if peak_blur(a, before).max(peak_blur(b, after)) >= (6.0 * s).max(rest_blur + 6.0 * s) {
        return Some("blur-through");
    }
    let mut between = 0usize;
    let mut overlap = 0usize;
    for idx in near.0..=near.1 {
        let oa = a.samples.opacity[idx];
        let ob = b.samples.opacity[idx];
        if (oa > 0.05 && oa < 0.95) || (ob > 0.05 && ob < 0.95) {
            between += 1;
            if oa > 0.05 && ob > 0.05 {
                overlap += 1;
            }
        }
    }
    if between as f64 >= 0.15 * view.fps {
        if overlap as f64 >= 0.1 * view.fps {
            return Some("dissolve");
        }
        return if dark_under(view, change, plate_list) {
            Some("fade-black")
        } else {
            None
        };
    }
    if flash_near(view, plate_list, change.at) {
        return Some("flash");
    }
    Some("cut")
}

pub fn flat_joins(view: &CheckView) -> Vec<f64> {
    let plate_list = plates(view);
    let mut found = Vec::new();
    for &item in &plate_list {
        if matches!(item.kind, LayerType::Video | LayerType::Image) {
            continue;
        }
        let op = &item.samples.opacity;
        for idx in 1..op.len() {
            if !(op[idx] >= 0.9 && op[idx - 1] < 0.1) {
                continue;
            }
            let mut len = 0usize;
            while idx + len < op.len() && op[idx + len] >= 0.5 {
                len += 1;
            }
            let before = top_plate(&plate_list, idx - 1);
            let after = top_plate(&plate_list, (idx + len).min(op.len() - 1));
            if len as f64 / view.fps <= 0.401
                && let (Some(b), Some(a)) = (before, after)
                && b.id != a.id
                && a.id != item.id
            {
                found.push(view.times[idx]);
            }
        }
    }
    found
}

pub fn pulses(view: &CheckView) -> Vec<ScalePulse> {
    let mut found: Vec<(ScalePulse, usize)> = Vec::new();
    let rise = (0.2 * view.fps).round().max(1.0) as usize;
    let whole = (0.45 * view.fps).round().max(2.0) as usize;
    let last = view.times.len().saturating_sub(1);
    for item in &view.items {
        if item.is_mask || max_opacity(item) < 0.3 {
            continue;
        }
        let sc = &item.samples.scale;
        let op = &item.samples.opacity;
        for idx in 1..last {
            if op[idx] < 0.5 || op[idx - 1] < 0.5 {
                continue;
            }
            if sc[idx] <= sc[idx - 1] + 1e-4 || sc[idx] < sc[idx + 1] - 1e-4 {
                continue;
            }
            let mut from = idx - 1;
            let low_bound = idx.saturating_sub(rise);
            let mut back = idx - 1;
            loop {
                if op[back] < 0.5 {
                    break;
                }
                if sc[back] < sc[from] {
                    from = back;
                }
                if back == low_bound {
                    break;
                }
                back -= 1;
            }
            let rest = (sc[from] as f64).max(1e-6);
            let amount = sc[idx] as f64 / rest - 1.0;
            if !(0.01..=0.105).contains(&amount) {
                continue;
            }
            let mut returned = false;
            let hi = (from + whole).min(last);
            for next in (idx + 1)..=hi {
                if op[next] < 0.5 {
                    break;
                }
                if sc[next] as f64 / rest - 1.0 <= amount / 3.0 {
                    returned = true;
                    break;
                }
            }
            if !returned {
                continue;
            }
            found.push((
                ScalePulse {
                    at: view.times[idx],
                    peak: view.times[idx],
                    amount: (amount * 100.0).round() / 100.0,
                    item_id: item.id.clone(),
                },
                item.z,
            ));
        }
    }
    found.sort_by(|a, b| a.0.at.total_cmp(&b.0.at).then_with(|| a.1.cmp(&b.1)));
    let mut merged: Vec<ScalePulse> = Vec::new();
    for (pulse, _) in found {
        if merged
            .last()
            .is_some_and(|prev| pulse.at - prev.at <= 1.5 / view.fps)
        {
            continue;
        }
        merged.push(pulse);
    }
    merged
}

fn kicks(view: &CheckView) -> Vec<ScalePulse> {
    let mut by_item: HashMap<String, Vec<ScalePulse>> = HashMap::new();
    for p in pulses(view) {
        by_item.entry(p.item_id.clone()).or_default().push(p);
    }
    let mut found = Vec::new();
    for list in by_item.into_values() {
        let mut run = vec![list[0].clone()];
        for p in list.into_iter().skip(1) {
            if p.at - run.last().unwrap().at <= 2.5 {
                run.push(p);
            } else {
                if run.len() >= 3 {
                    found.extend(run);
                }
                run = vec![p];
            }
        }
        if run.len() >= 3 {
            found.extend(run);
        }
    }
    found.sort_by(|a, b| a.at.total_cmp(&b.at));
    found
}

pub fn text_entrances(view: &CheckView) -> Vec<TextEntrance> {
    let timed = view.speech_timed();
    let all_motions = view.motions();
    let own_entrances = view.entrances();
    let step = 1.0 / view.fps;

    let mut all = Vec::new();
    for item in view.reading_texts() {
        let Some(first) = item.samples.opacity.iter().position(|&v| v > 0.05) else {
            continue;
        };
        let at = view.times[first];
        let own = own_entrances.iter().find(|m| m.item_id == item.id);
        let starting: Vec<&MotionGroup> =
            motions_near(view, &all_motions, item, at - step, at + step)
                .into_iter()
                .filter(|m| {
                    (m.start - at).abs() <= 1.5 * step
                        || own.is_some_and(|o| {
                            o.item_id == m.item_id && (o.start - m.start).abs() < 1e-6
                        })
                })
                .collect();
        let tag = entrance_tag(view, item, &starting, first);
        let move_key = if timed.contains(&item.id) {
            Some("voice captions".to_string())
        } else {
            item.move_id.clone()
        };
        all.push((
            TextEntrance {
                item_id: item.id.clone(),
                at,
                tag,
            },
            move_key,
        ));
    }
    all.sort_by(|a, b| a.0.at.total_cmp(&b.0.at));
    let mut seen: HashSet<String> = HashSet::new();
    all.into_iter()
        .filter(|(entry, move_key)| {
            let Some(mk) = move_key else {
                return true;
            };
            let key = format!("{mk}\n{}", entry.tag.unwrap_or(""));
            seen.insert(key)
        })
        .map(|(entry, _)| entry)
        .collect()
}

fn entrance_tag(
    view: &CheckView,
    item: &ViewItem,
    starting: &[&MotionGroup],
    first: usize,
) -> Option<&'static str> {
    let tweens: Vec<&crate::types::ViewTween> = starting
        .iter()
        .flat_map(|m| m.tween_indices.iter().map(|&i| &view.tweens[i]))
        .collect();
    if tweens
        .iter()
        .any(|t| matches!(t.unit.as_str(), "words" | "word") && t.stagger > 0.0)
    {
        return Some("type-words");
    }
    if tweens
        .iter()
        .any(|t| matches!(t.unit.as_str(), "letters" | "letter" | "characters") && t.stagger > 0.0)
    {
        return Some("type-letters");
    }
    let presets: Vec<&str> = starting
        .iter()
        .filter_map(|m| preset_of_motion(view, m))
        .collect();
    for p in &presets {
        if let Some(tag) = text_preset_tag(p) {
            return Some(tag);
        }
    }
    if presets.contains(&"glitch") {
        return None;
    }
    if tweens.iter().any(|t| t.text_clip) {
        return Some("type-mask-rise");
    }
    let keys: HashSet<&str> = tweens
        .iter()
        .flat_map(|t| t.keys.iter().map(String::as_str))
        .collect();
    if keys.contains("reveal") {
        return Some("type-mask-rise");
    }
    if keys.contains("y") && !item.clip_ids.is_empty() {
        return Some("type-mask-rise");
    }
    if keys.contains("blur") {
        return Some("type-blur-in");
    }
    if keys.contains("scaleX") || keys.contains("scaleY") {
        return Some("type-pop");
    }
    if keys.contains("x") || keys.contains("y") {
        return Some("type-slide");
    }
    if !keys.is_empty() && keys.iter().all(|&k| k == "opacity" || k == "visible") {
        return if starting
            .iter()
            .any(|m| m.duration > 1.5 / view.fps && keys_of_motion(view, m).contains("opacity"))
        {
            Some("type-fade")
        } else {
            Some("type-cut")
        };
    }
    let next_idx = (first + 1).min(item.samples.opacity.len().saturating_sub(1));
    if item.samples.opacity[next_idx] as f64 >= 0.9 * max_opacity(item) {
        Some("type-cut")
    } else {
        None
    }
}

/// Runs the full technique detector over `view`, returning `{ tag: Vec<TechniqueUse> }` sorted by time.
pub fn techniques_used(view: &CheckView) -> BTreeMap<String, Vec<TechniqueUse>> {
    let mut found: BTreeMap<String, Vec<TechniqueUse>> = BTreeMap::new();
    let add =
        |map: &mut BTreeMap<String, Vec<TechniqueUse>>, tag: &str, use_entry: TechniqueUse| {
            map.entry(tag.to_string()).or_default().push(use_entry);
        };
    let simple_use = |at: f64, item_id: Option<&str>| TechniqueUse {
        at: sec(at),
        item_id: item_id.map(String::from),
        strength: None,
        frames: None,
        shape: None,
        rate: None,
        join: false,
        cue: None,
        move_id: None,
    };

    let s = view.scale_of();
    let step = 1.0 / view.fps;
    let all_motions = view.motions();
    let plate_list = plates(view);

    // 1. Transitions & glitch hits & flash cards
    let changes = transitions(view);
    for ch in &changes {
        if let Some(tag) = ch.tag {
            add(&mut found, tag, simple_use(ch.at, Some(&ch.item_id)));
        }
    }
    let mut glitch_times: HashSet<i64> = changes
        .iter()
        .filter(|c| c.tag == Some("glitch-hit"))
        .map(|c| (sec(c.at) * 100.0).round() as i64)
        .collect();
    for m in &all_motions {
        if preset_of_motion(view, m) == Some("glitch") {
            let k = (sec(m.start) * 100.0).round() as i64;
            if glitch_times.insert(k) {
                add(
                    &mut found,
                    "glitch-hit",
                    simple_use(m.start, Some(&m.item_id)),
                );
            }
        }
    }
    for &item in &plate_list {
        let card = !matches!(item.kind, LayerType::Video | LayerType::Image);
        let op = &item.samples.opacity;
        let luma = &item.samples.luma;
        for idx in 0..view.times.len() {
            let light = luma[idx] >= 0.85;
            let spike = card && (idx < 2 || op[idx - 2] < 0.1);
            if !(op[idx] >= 0.5 && (light || spike)) || (idx > 0 && op[idx - 1] >= 0.5) {
                continue;
            }
            let mut len = 0usize;
            let mut peak = 0.0_f64;
            while idx + len < view.times.len() && op[idx + len] >= 0.5 {
                let l = if light && luma[idx + len].is_finite() {
                    luma[idx + len] as f64
                } else {
                    1.0
                };
                peak = peak.max(op[idx + len] as f64 * l);
                len += 1;
            }
            let max_s = if light { 0.35 } else { 0.15 };
            let t = view.times[idx];
            let already = found
                .get("flash")
                .is_some_and(|list| list.iter().any(|e| (e.at - t).abs() < 0.4));
            if len as f64 / view.fps <= max_s && !already {
                add(
                    &mut found,
                    "flash",
                    TechniqueUse {
                        at: sec(t),
                        item_id: Some(item.id.clone()),
                        strength: Some((peak * 100.0).round() / 100.0),
                        frames: Some(((len as f64 / view.fps) * 30.0).round().max(1.0) as u32),
                        shape: Some("card".to_string()),
                        rate: None,
                        join: false,
                        cue: None,
                        move_id: None,
                    },
                );
            }
        }
    }
    let joins = flat_joins(view);
    if let Some(flashes) = found.get_mut("flash") {
        for entry in flashes {
            if joins
                .iter()
                .any(|&jt| (jt - entry.at).abs() <= step + 0.001)
            {
                entry.join = true;
            }
        }
    }

    // 2. Content cuts + beat-cut / syncopated
    let mut all_cuts: Vec<f64> = changes
        .iter()
        .filter(|c| c.tag == Some("cut"))
        .map(|c| c.at)
        .collect();
    for t in view.cuts().into_iter().filter(|&t| t > 0.0) {
        if !changes.iter().any(|c| (c.at - t).abs() < 0.3) {
            add(&mut found, "cut", simple_use(t, None));
            all_cuts.push(t);
        }
    }
    if let Some(rhythm) = &view.rhythm
        && rhythm.bpm > 0.0
    {
        let beat = 60.0 / rhythm.bpm;
        for &t in &all_cuts {
            let beats = (t - rhythm.offset) / beat;
            let off = (beats - beats.round()).abs() * beat;
            if off <= step + 0.001 {
                add(&mut found, "beat-cut", simple_use(t, None));
            } else if off >= 0.2 * beat {
                add(&mut found, "syncopated", simple_use(t, None));
            }
        }
    }

    // 3. Camera: slow-push, drift, parallax, screen-zoom, speed-ramp, freeze-frame
    struct SlowMove<'a> {
        m: &'a MotionGroup,
        item: &'a ViewItem,
        speed: f64,
    }
    let mut slow_moves: Vec<SlowMove<'_>> = Vec::new();
    for m in &all_motions {
        let Some(item) = view.item_by_id(&m.item_id) else {
            continue;
        };
        if item.kind == LayerType::Text || item.is_mask || m.duration < 1.2 {
            continue;
        }
        let from = view.frame_at(m.start);
        let to = view.frame_at(m.end);
        if to <= from {
            continue;
        }
        let share = view
            .frame_share(box_at(item, from))
            .max(view.frame_share(box_at(item, to)));
        if share < 0.15 {
            continue;
        }
        let camera = share >= 0.4;
        let keys = keys_of_motion(view, m);
        let seconds = (view.times[to] - view.times[from]).max(1e-6);
        let growth = item.samples.scale[to] as f64 / (item.samples.scale[from] as f64).max(1e-6);
        let (ax, ay) = box_at(item, from).center();
        let (bx, by) = box_at(item, to).center();
        let travel = (bx - ax).hypot(by - ay) / view.width.max(1.0);
        if (keys.contains("scaleX") || keys.contains("scaleY"))
            && (growth - 1.0).abs() >= 0.02
            && (growth - 1.0).abs() / seconds <= 0.15
        {
            if camera {
                add(&mut found, "slow-push", simple_use(m.start, Some(&item.id)));
            }
            slow_moves.push(SlowMove {
                m,
                item,
                speed: (growth - 1.0).abs() / seconds + travel / seconds,
            });
        } else if (keys.contains("x") || keys.contains("y"))
            && travel >= 0.01
            && travel / seconds <= 0.08
        {
            if camera {
                add(&mut found, "drift", simple_use(m.start, Some(&item.id)));
            }
            slow_moves.push(SlowMove {
                m,
                item,
                speed: travel / seconds,
            });
        }
    }
    for (i, first) in slow_moves.iter().enumerate() {
        for second in &slow_moves[i + 1..] {
            if second.item.id == first.item.id {
                continue;
            }
            let first_chain = view.chain_of(first.item);
            let second_chain = view.chain_of(second.item);
            if first_chain.iter().any(|c| c.id == second.item.id)
                || second_chain.iter().any(|c| c.id == first.item.id)
            {
                continue;
            }
            let overlap = first.m.end.min(second.m.end) - first.m.start.max(second.m.start);
            if overlap >= 0.5 * first.m.duration.min(second.m.duration)
                && first.speed.max(second.speed) >= 1.5 * first.speed.min(second.speed)
            {
                let at = first.m.start.max(second.m.start);
                if !found
                    .get("parallax")
                    .is_some_and(|l| l.iter().any(|e| (e.at - at).abs() < 0.5))
                {
                    add(&mut found, "parallax", simple_use(at, Some(&first.item.id)));
                }
            }
        }
    }
    for retime in &view.retimes {
        let tag = if retime.to == 0.0 {
            Some("freeze-frame")
        } else if (retime.to - 1.0).abs() > 1e-6 {
            Some("speed-ramp")
        } else {
            None
        };
        if let Some(tag) = tag
            && !found
                .get(tag)
                .is_some_and(|l| l.iter().any(|e| (e.at - retime.start).abs() < 0.1))
        {
            add(
                &mut found,
                tag,
                simple_use(retime.start, Some(&retime.item_id)),
            );
        }
    }

    // 4. Effects (3D orbit, shake, particles, light-sweep, speed-lines, rgb-split, grain, vignette, motion-blur)
    let transition_blurs: Vec<f64> = changes
        .iter()
        .filter(|c| matches!(c.tag, Some("zoom-through" | "whip-pan")))
        .map(|c| sec(c.at))
        .collect();
    let mut blur_ends: HashMap<&str, f64> = HashMap::new();
    for ef in &view.effects {
        if is_judder_blur(ef) {
            continue;
        }
        if MOTION_BLUR_KEYS.contains(&ef.effect.as_str()) {
            let prev = blur_ends.insert(ef.item_id.as_str(), ef.end);
            if prev.is_some_and(|pe| (pe - ef.start).abs() < 0.05) {
                continue;
            }
        }
        match ef.effect.as_str() {
            "3d-orbit" | "card-flip" => {
                add(
                    &mut found,
                    "orbit-3d",
                    simple_use(ef.start, Some(&ef.item_id)),
                );
            }
            "wiggle" => {
                let wx = ef.to.get("wiggleX").and_then(Value::as_f64).unwrap_or(3.0);
                let wy = ef.to.get("wiggleY").and_then(Value::as_f64).unwrap_or(3.0);
                let spd = ef.to.get("speed").and_then(Value::as_f64).unwrap_or(3.0);
                add(
                    &mut found,
                    "shake",
                    TechniqueUse {
                        at: sec(ef.start),
                        item_id: Some(ef.item_id.clone()),
                        strength: Some(
                            ((wx.max(wy) / (0.02 * view.width)).min(1.5) * 100.0).round() / 100.0,
                        ),
                        frames: Some(((ef.end - ef.start) * 30.0).round().max(1.0) as u32),
                        shape: Some("steady".to_string()),
                        rate: Some(spd),
                        join: false,
                        cue: None,
                        move_id: None,
                    },
                );
            }
            k if PARTICLE_KEYS.contains(&k) => {
                add(
                    &mut found,
                    "particles",
                    simple_use(ef.start, Some(&ef.item_id)),
                );
            }
            k if LIGHT_KEYS.contains(&k) => {
                add(
                    &mut found,
                    "light-sweep",
                    simple_use(ef.start, Some(&ef.item_id)),
                );
            }
            k if LINE_KEYS.contains(&k) => {
                add(
                    &mut found,
                    "speed-lines",
                    simple_use(ef.start, Some(&ef.item_id)),
                );
            }
            "rgb-shift" => {
                add(
                    &mut found,
                    "rgb-split",
                    simple_use(ef.start, Some(&ef.item_id)),
                );
            }
            kino_anim::PROGRAM_EFFECT => {
                add(
                    &mut found,
                    "gpu-program",
                    simple_use(ef.start, Some(&ef.item_id)),
                );
            }
            "grain" | "vignette" => {
                add(
                    &mut found,
                    ef.effect.as_str(),
                    simple_use(ef.start, Some(&ef.item_id)),
                );
            }
            k if MOTION_BLUR_KEYS.contains(&k)
                && !transition_blurs
                    .iter()
                    .any(|&tb| (tb - ef.start).abs() <= 0.8) =>
            {
                add(
                    &mut found,
                    "motion-blur",
                    simple_use(ef.start, Some(&ef.item_id)),
                );
            }
            _ => {}
        }
    }

    // Hand-made shakes from short wiggle/oscillate behaviors
    for beh in &view.behaviors {
        if beh.end - beh.start <= 0.5
            && !found
                .get("shake")
                .is_some_and(|l| l.iter().any(|e| (e.at - beh.start).abs() < 1.5 * step))
        {
            let decays = beh.decay >= 6.0 || (-beh.decay * (beh.end - beh.start)).exp() <= 0.35;
            add(
                &mut found,
                "shake",
                TechniqueUse {
                    at: sec(beh.start),
                    item_id: Some(beh.item_id.clone()),
                    strength: Some(
                        ((beh.amount / (0.02 * view.width)).min(1.5) * 100.0).round() / 100.0,
                    ),
                    frames: Some(((beh.end - beh.start) * 30.0).round().max(1.0) as u32),
                    shape: Some(if decays { "decay" } else { "steady" }.to_string()),
                    rate: Some((beh.rate * 100.0).round() / 100.0),
                    join: false,
                    cue: None,
                    move_id: None,
                },
            );
        }
    }

    // 5. Type techniques
    for entry in text_entrances(view) {
        if let Some(tag) = entry.tag {
            add(&mut found, tag, simple_use(entry.at, Some(&entry.item_id)));
        }
    }
    for item in view.reading_texts() {
        let first = item
            .samples
            .opacity
            .iter()
            .position(|&v| v > 0.05)
            .map(|i| view.times[i])
            .unwrap_or(0.0);
        if item.counter {
            add(
                &mut found,
                "type-counter",
                simple_use(first, Some(&item.id)),
            );
        }
        if item.texts.as_ref().is_some_and(|t| t.len() >= 2) {
            add(&mut found, "type-swap", simple_use(first, Some(&item.id)));
        }
        if view.drawn_size(item) >= 0.2 * view.width.min(view.height) {
            add(&mut found, "type-giant", simple_use(first, Some(&item.id)));
        }
        if let Some(kin) = all_motions.iter().find(|m| {
            m.item_id == item.id
                && m.kind == "custom"
                && m.duration >= 0.4
                && m.start >= first + 0.3
                && keys_of_motion(view, m)
                    .iter()
                    .any(|&k| matches!(k, "scaleX" | "scaleY" | "x" | "y" | "rotation"))
        }) {
            add(
                &mut found,
                "type-kinetic",
                simple_use(kin.start, Some(&item.id)),
            );
        }
    }

    // 6. Depth blur
    let reading_ids: HashSet<&str> = view
        .reading_texts()
        .into_iter()
        .map(|i| i.id.as_str())
        .collect();
    for back in view
        .items
        .iter()
        .filter(|i| matches!(i.kind, LayerType::Video | LayerType::Image) && !i.is_mask)
    {
        for idx in 0..view.times.len() {
            let b_val = (back.samples.blur[idx] as f64).max(back.blur);
            if back.samples.opacity[idx] < 0.5
                || b_val < 6.0 * s
                || view.frame_share(box_at(back, idx)) < 0.6
                || covered_at(view, back, idx)
            {
                continue;
            }
            let has_sharp = view.items.iter().any(|front| {
                front.z > back.z
                    && !front.is_mask
                    && front.kind != LayerType::Group
                    && front.samples.opacity[idx] >= 0.5
                    && (front.samples.blur[idx] as f64) <= 2.0 * s
                    && if front.kind == LayerType::Text {
                        reading_ids.contains(front.id.as_str())
                    } else {
                        view.frame_share(box_at(front, idx)) >= 0.03
                    }
            });
            if has_sharp {
                add(
                    &mut found,
                    "depth-blur",
                    simple_use(view.times[idx], Some(&back.id)),
                );
                break;
            }
        }
    }

    // 7. Split screen
    let clips: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|i| matches!(i.kind, LayerType::Video | LayerType::Image) && !i.is_mask)
        .collect();
    let fps_round = view.fps.round().max(1.0) as usize;
    for a in 0..clips.len() {
        for b in (a + 1)..clips.len() {
            let mut run = 0usize;
            for idx in 0..view.times.len() {
                let sa = view.frame_share(box_at(clips[a], idx));
                let sb = view.frame_share(box_at(clips[b], idx));
                let ok = (0.15..=0.67).contains(&sa)
                    && (0.15..=0.67).contains(&sb)
                    && clips[a].samples.opacity[idx] >= 0.9
                    && clips[b].samples.opacity[idx] >= 0.9
                    && !covered_at(view, clips[a], idx)
                    && !covered_at(view, clips[b], idx)
                    && {
                        let ba = box_at(clips[a], idx);
                        let bb = box_at(clips[b], idx);
                        overlap_area(ba, bb) <= 0.2 * area(ba).min(area(bb))
                    };
                run = if ok { run + 1 } else { 0 };
                if run == fps_round {
                    add(
                        &mut found,
                        "split-screen",
                        simple_use(view.times[idx + 1 - run], Some(&clips[a].id)),
                    );
                    break;
                }
            }
        }
    }

    // 8. Type behind a cut-out subject
    let cutouts: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|i| i.cutout_of.is_some() && !i.is_mask)
        .collect();
    if !cutouts.is_empty() {
        for word in view.reading_texts() {
            let mut earliest: Option<usize> = None;
            for &cut in &cutouts {
                let Some(src_clip) = cut.cutout_of.as_deref().and_then(|id| view.item_by_id(id))
                else {
                    continue;
                };
                if !(src_clip.z < word.z && word.z < cut.z) {
                    continue;
                }
                if let Some(at_idx) = (0..view.times.len()).find(|&idx| {
                    word.samples.opacity[idx] >= 0.5
                        && cut.samples.opacity[idx] >= 0.5
                        && overlap_area(box_at(word, idx), box_at(cut, idx)) > 0.0
                }) {
                    earliest = Some(earliest.map_or(at_idx, |e| e.min(at_idx)));
                }
            }
            if let Some(idx) = earliest {
                add(
                    &mut found,
                    "type-behind",
                    simple_use(view.times[idx], Some(&word.id)),
                );
            }
        }
    }

    // 9. Rhythm: beat-kick & hold
    for pulse in kicks(view) {
        add(
            &mut found,
            "beat-kick",
            TechniqueUse {
                at: sec(pulse.at),
                item_id: Some(pulse.item_id),
                strength: Some(((pulse.amount / 0.1).min(1.0) * 100.0).round() / 100.0),
                frames: Some(12),
                shape: Some("pulse".to_string()),
                rate: None,
                join: false,
                cue: None,
                move_id: None,
            },
        );
    }
    let mut bounds: Vec<f64> = vec![0.0, view.duration];
    bounds.extend(changes.iter().map(|c| c.at));
    bounds.extend(all_cuts.iter().copied());
    bounds.sort_by(f64::total_cmp);
    for pair in bounds.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        if end - start < 3.0 {
            continue;
        }
        let mid_idx = view.frame_at((start + end) * 0.5);
        let busy = all_motions.iter().any(|m| {
            m.start < end
                && m.end > start
                && view
                    .item_by_id(&m.item_id)
                    .is_some_and(|it| it.samples.opacity[view.frame_at(start.max(m.start))] > 0.05)
        }) || view.items.iter().any(|it| {
            (it.kind == LayerType::Video
                || it.samples.moving.as_ref().is_some_and(|mv| mv[mid_idx] > 0))
                && it.samples.opacity[mid_idx] > 0.05
        });
        if !busy {
            add(&mut found, "hold", simple_use(start, None));
        }
    }

    // 10. Set pieces recorded on scene.moves
    for mv in &view.moves {
        for tag in &mv.tags {
            let already = found.get(tag).is_some_and(|l| {
                l.iter()
                    .any(|e| e.at >= mv.start - 0.3 && e.at <= mv.end + 0.3)
            });
            if already {
                continue;
            }
            if let Some(trig) = &mv.trigger {
                let at = trig.get("at").and_then(Value::as_f64).unwrap_or(mv.start);
                let weight = trig.get("weight").and_then(Value::as_f64).unwrap_or(0.5);
                let cue = trig.get("cue").and_then(Value::as_str).map(String::from);
                add(
                    &mut found,
                    tag,
                    TechniqueUse {
                        at: sec(at),
                        item_id: None,
                        strength: Some((weight * 100.0).round() / 100.0),
                        frames: Some(((mv.end - mv.start) * 30.0).round().max(1.0) as u32),
                        shape: Some("decay".to_string()),
                        rate: None,
                        join: false,
                        cue,
                        move_id: Some(mv.id.clone()),
                    },
                );
            } else {
                add(&mut found, tag, simple_use(mv.start, None));
            }
        }
    }

    for list in found.values_mut() {
        list.sort_by(|a, b| a.at.total_cmp(&b.at));
    }
    found
}

/// Counts uses per detected tag, sorted most-used first then alphabetically.
pub fn technique_counts(found: &BTreeMap<String, Vec<TechniqueUse>>) -> Vec<(String, usize)> {
    let mut entries: Vec<(String, usize)> =
        found.iter().map(|(k, v)| (k.clone(), v.len())).collect();
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    entries
}

/// Formats technique counts into `"cut 12, type-pop 5, slow-push 2"`.
pub fn techniques_line(counts: &[(String, usize)], limit: usize) -> String {
    if counts.is_empty() {
        return "none found".to_string();
    }
    let shown = counts
        .iter()
        .take(limit)
        .map(|(tag, c)| format!("{tag} {c}"))
        .collect::<Vec<_>>()
        .join(", ");
    if counts.len() > limit {
        format!("{shown}, +{} more", counts.len() - limit)
    } else {
        shown
    }
}
