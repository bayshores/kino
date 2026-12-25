//! How much of a scene kino made, reported as a fact beside check's returns line.
//! Never a rule, a warning or a target: the agent sees its
//! own number, the deck's unused cards, and the saved references' labels where they have them.
//!
//! The share is read at every sampled frame, by screen time and by frame area. Made: lettering
//! that is not a caption, drawn shapes and paths (not a letterbox bar, not the background), every
//! layer a move placed, a cut-out on a new plate (its own clip hidden under it) or with a look on
//! it, particles and drawn overlays, footage shown only through lettering (a matte), and what a GPU
//! program draws on a shape: as much of the frame as the program changes. Words a program prints
//! from a hidden text count as type while the drawn picture shows them, on a clip too. Imported
//! footage and found clips never count, whatever they show, nor does a program on one of them that
//! prints no words (a look); a caption and its pill count under caption.

use kino_schema::LayerType;
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use kino_anim::PROGRAM_EFFECT;

use crate::check_view::{CheckView, ViewItem, area, intersection};
use crate::programs::{changes_near, prints_at};
use crate::types::{CheckContext, Rect, ReferenceSpec, ViewEffect};

/// An item at this opacity or more is shown.
const SHOWN: f32 = 0.5;
/// The particle looks but light leaks.
const PARTICLES: [&str; 11] = [
    "embers",
    "sparks",
    "snow",
    "dust",
    "rain",
    "streaks",
    "bokeh",
    "fog",
    "explosion",
    "fire",
    "smoke",
];
const SUBTITLE_ROLES: [&str; 2] = ["caption", "speech"];
/// The frame is read on a grid of cells; a layer covers the cells whose centers it holds (48 by
/// 27 cells: 40 px at 1920 wide).
const GRID_X: usize = 48;
const GRID_Y: usize = 27;
/// A guess, not measured: particles and drawn lines ink about a quarter of the layer box they are
/// drawn over, and so does a look on a cut-out over its own clip or a program over what it reads of
/// other pictures. Their time counts in full; only their area is weighed by this, and the line says
/// so when it did.
const SPARSE_INK: f64 = 0.25;
/// Effects that grade or clean a picture: a cut-out carrying only these still shows its source.
const CLEANUP: [&str; 12] = [
    "deblock",
    "grain",
    "sharpen",
    "denoise",
    "curves",
    "lut",
    "color-grade",
    "color-look",
    "white-balance",
    "hue-saturation",
    "color-wheels",
    "exposure",
];
const DRAWN: [&str; 4] = ["speed-lines", "impact-lines", "film-burn", "lightning"];
const BAR_EDGE: f64 = 2.0;
/// The kinds of made element, in the order the line names them.
pub const MADE_KINDS: [&str; 5] = ["type", "graphic", "cutout", "particle", "matte"];

/// A saved reference's own made share: its labeled moments that name "made", of all its labeled
/// moments (`referenceMade`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReferenceMade {
    pub id: String,
    pub made: usize,
    pub total: usize,
}

/// The deck's cards the scene uses and leaves unused (`deckUse` over `deckInPlay`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DeckUse {
    pub used: Vec<String>,
    pub unused: Vec<String>,
}

/// The made share of one scene (`madeTime`), with the deck's use and the references' own shares.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MadeShare {
    /// Sampled frames read, and the rate they were sampled at.
    pub frames: usize,
    pub fps: f64,
    /// Share of the frames with a made element, and the mean share of the frame area they cover.
    pub time: f64,
    pub area: f64,
    /// Share of the frames each of [`MADE_KINDS`] shows in, in that order.
    pub kinds: [f64; 5],
    /// Share of the frames with a caption, and the mean share of the area captions cover.
    pub caption_time: f64,
    pub caption_area: f64,
    /// Whether thin ink (particles, drawn lines, a look on a cut-out) was weighed by a guess.
    pub guessed: bool,
    /// Whether the check drew no program, so the words one prints count while the program is on.
    #[serde(default)]
    pub undrawn: bool,
    /// The saved references with labeled moments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<ReferenceMade>,
    /// The deck's use, when the scene has the project's deck.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deck: Option<DeckUse>,
}

fn effect_on(entry: &ViewEffect, time: f64) -> bool {
    (entry.hold_before || entry.start <= time) && (entry.hold_after || time <= entry.end)
}

fn opacity_at(item: &ViewItem, index: usize) -> f32 {
    item.samples.opacity.get(index).copied().unwrap_or(0.0)
}

/// The ids of caption texts (add_captions, keep_line, a caption or speech role) and the painted
/// groups and plates around them (a caption pill counts as the caption, never as a made graphic).
fn caption_ids(view: &CheckView) -> HashSet<String> {
    let mut ids = view.speech_timed();
    for item in &view.items {
        if item.kind != LayerType::Text
            || !item
                .role
                .as_deref()
                .is_some_and(|r| SUBTITLE_ROLES.contains(&r))
        {
            continue;
        }
        let mut current = Some(item);
        while let Some(entry) = current {
            if ids.contains(&entry.id) {
                break;
            }
            ids.insert(entry.id.clone());
            current = entry
                .parent_id
                .as_deref()
                .and_then(|id| view.item_by_id(id));
        }
        ids.insert(item.id.clone());
    }
    ids
}

fn is_bar(view: &CheckView, rect: Rect) -> bool {
    let wide = rect.x1 - rect.x0 >= 0.95 * view.width
        && (rect.y0 <= BAR_EDGE || rect.y1 >= view.height - BAR_EDGE);
    let tall = rect.y1 - rect.y0 >= 0.95 * view.height
        && (rect.x0 <= BAR_EDGE || rect.x1 >= view.width - BAR_EDGE);
    wide || tall
}

fn subject_box_at(item: &ViewItem, index: usize) -> Option<Rect> {
    let subject = item.samples.subject.as_ref()?;
    Some(Rect::new(
        *subject.x0.get(index)? as f64,
        *subject.y0.get(index)? as f64,
        *subject.x1.get(index)? as f64,
        *subject.y1.get(index)? as f64,
    ))
}

/// A box turned by `turn` radians, as its own rectangle:
/// (cx, cy, w, h, cos, sin), or `None` when it is upright or too near 45 degrees to solve.
fn turned_box(rect: Rect, turn: f64) -> Option<(f64, f64, f64, f64, f64, f64)> {
    if !turn.is_finite() || turn.sin().abs() < 0.02 {
        return None;
    }
    let (cos, sin) = (turn.cos(), turn.sin());
    let (c, s) = (cos.abs(), sin.abs());
    let (big_w, big_h) = (rect.x1 - rect.x0, rect.y1 - rect.y0);
    let d = c * c - s * s;
    if d.abs() < 0.2 {
        return None;
    }
    let (w, h) = ((big_w * c - big_h * s) / d, (big_h * c - big_w * s) / d);
    if !(w > 0.0 && h > 0.0) {
        return None;
    }
    Some((
        (rect.x0 + rect.x1) / 2.0,
        (rect.y0 + rect.y1) / 2.0,
        w,
        h,
        cos,
        sin,
    ))
}

/// How solidly the programs on a shape cover its box with what they draw, and whether that is a
/// guess because they draw over other pictures; None when they draw nothing there, or only a look on
/// a layer that has a picture of its own.
fn drawn_by_program(
    view: &CheckView,
    item: &ViewItem,
    live: &[&ViewEffect],
    index: usize,
    prints: bool,
) -> Option<(f64, bool)> {
    let look = matches!(
        item.kind,
        LayerType::Video | LayerType::Image | LayerType::Group
    );
    if item.kind == LayerType::Text || (look && !prints) {
        return None;
    }
    let boxed = view.frame_share(view.visible_box_at(item, index));
    let programs = live.iter().filter(|e| e.effect == PROGRAM_EFFECT);
    let (weight, borrows) = programs
        .map(|effect| {
            let drawn = changes_near(view, effect, view.times[index]).unwrap_or(boxed);
            let weight = if boxed > 0.0 {
                (drawn / boxed).min(1.0)
            } else {
                0.0
            };
            // Layers under a drawn place stand in it, but its own picture is solid.
            (weight, effect.see_through && !effect.place)
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))?;
    let reads_footage = (view.program_inputs.iter())
        .filter(|(reader, _)| *reader == item.id)
        .filter_map(|(_, read)| view.item_by_id(read))
        .any(|read| read.kind == LayerType::Video || read.kind == LayerType::Image);
    if weight <= 0.0 {
        None
    } else if look || borrows || reads_footage {
        Some((weight * SPARSE_INK, true))
    } else {
        Some((weight, false))
    }
}

/// Marks the cells whose centers `rect` holds (inside its turned rectangle when it is turned)
/// with at least `weight`.
fn paint(grid: &mut [f64], view: &CheckView, rect: Rect, weight: f64, turn: f64) {
    let cell_w = view.width / GRID_X as f64;
    let cell_h = view.height / GRID_Y as f64;
    let turned = turned_box(rect, turn);
    let from_x = (rect.x0 / cell_w - 0.5).ceil();
    let to_x = (rect.x1 / cell_w - 0.5).floor();
    let from_y = (rect.y0 / cell_h - 0.5).ceil();
    let to_y = (rect.y1 / cell_h - 0.5).floor();
    if [from_x, to_x, from_y, to_y].iter().any(|v| v.is_nan()) {
        return;
    }
    let (from_x, to_x) = (from_x.max(0.0), to_x.min((GRID_X - 1) as f64));
    let (from_y, to_y) = (from_y.max(0.0), to_y.min((GRID_Y - 1) as f64));
    if from_x > to_x || from_y > to_y {
        return;
    }
    for y in from_y as usize..=to_y as usize {
        for x in from_x as usize..=to_x as usize {
            if let Some((cx, cy, w, h, cos, sin)) = turned {
                let dx = (x as f64 + 0.5) * cell_w - cx;
                let dy = (y as f64 + 0.5) * cell_h - cy;
                if (dx * cos + dy * sin).abs() > w / 2.0 || (dy * cos - dx * sin).abs() > h / 2.0 {
                    continue;
                }
            }
            let cell = &mut grid[y * GRID_X + x];
            *cell = cell.max(weight);
        }
    }
}

fn mean(grid: &[f64]) -> f64 {
    grid.iter().sum::<f64>() / grid.len() as f64
}

/// The made share by screen time and frame area, read at every sampled frame (`madeTime`).
pub fn made_time(view: &CheckView) -> MadeShare {
    // The view also samples the moment the scene ends, which is no frame of the film.
    let end = view
        .times
        .last()
        .is_some_and(|&t| t >= view.duration - 1e-6);
    let frames = (view.times.len() - usize::from(end)).max(view.times.len().min(1));
    let mut out = MadeShare {
        frames,
        fps: view.fps,
        ..MadeShare::default()
    };
    if frames == 0 {
        return out;
    }
    let captions = caption_ids(view);
    let mut effects: HashMap<&str, Vec<&ViewEffect>> = HashMap::new();
    for entry in &view.effects {
        effects
            .entry(entry.item_id.as_str())
            .or_default()
            .push(entry);
    }
    let frame = Rect::new(0.0, 0.0, view.width, view.height);
    let mut made = vec![0.0; GRID_X * GRID_Y];
    let mut said = vec![0.0; GRID_X * GRID_Y];
    let mut guessed = false;
    let mut counts = [0usize; 5];
    let (mut made_frames, mut made_area, mut caption_frames, mut caption_area) = (0, 0.0, 0, 0.0);
    for (index, &time) in view.times.iter().enumerate().take(frames) {
        made.fill(0.0);
        said.fill(0.0);
        let mut has = [false; 5];
        let mut captioned = false;
        for item in &view.items {
            if item.is_mask || opacity_at(item, index) < SHOWN {
                continue;
            }
            let shown = view.visible_box_at(item, index);
            let live: Vec<&ViewEffect> = effects
                .get(item.id.as_str())
                .map(|list| {
                    list.iter()
                        .copied()
                        .filter(|e| effect_on(e, time))
                        .collect()
                })
                .unwrap_or_default();
            let prints = prints_at(view, item, time);
            if let Some((weight, guess)) = drawn_by_program(view, item, &live, index, prints) {
                has[0] |= prints;
                // Words over other pictures are all it draws there; else the picture is its own too.
                has[1] |= !(prints && guess);
                paint(&mut made, view, shown, weight, 0.0);
                guessed |= guess;
                continue;
            }
            if item.scene_background || item.role.as_deref() == Some("background") {
                continue;
            }
            if captions.contains(&item.id) {
                if item.kind == LayerType::Text || item.painted {
                    captioned = true;
                    paint(&mut said, view, shown, 1.0, 0.0);
                }
                continue;
            }
            let sparse = if live.iter().any(|e| PARTICLES.contains(&e.effect.as_str())) {
                Some(3)
            } else if live.iter().any(|e| DRAWN.contains(&e.effect.as_str())) {
                Some(1)
            } else {
                None
            };
            if let Some(kind) = sparse {
                has[kind] = true;
                paint(&mut made, view, shown, SPARSE_INK, 0.0);
                guessed = true;
            }
            let placed = item.move_id.as_deref().is_some_and(|id| !id.is_empty())
                && item.role.as_deref() == Some("decor");
            let turn = item.samples.turn.get(index).copied().unwrap_or(0.0) as f64;
            let (mut kind, mut own, mut weight) = (None, shown, 1.0);
            if item.kind == LayerType::Text {
                kind = Some(0);
            } else if item.kind == LayerType::Video || item.kind == LayerType::Image {
                if let Some(of) = item.cutout_of.as_deref() {
                    let source = view.item_by_id(of);
                    let new_plate = source.is_none_or(|source| opacity_at(source, index) <= 0.05);
                    let looked = live.iter().any(|e| !CLEANUP.contains(&e.effect.as_str()));
                    if placed || new_plate || looked {
                        kind = Some(2);
                        own = subject_box_at(item, index).unwrap_or(shown);
                        // Over its own clip the figure is the source's pixels: only its look is made.
                        if !new_plate {
                            weight = SPARSE_INK;
                            guessed = true;
                        }
                    }
                } else if item
                    .mask_id
                    .as_deref()
                    .and_then(|id| view.item_by_id(id))
                    .is_some_and(|mask| mask.kind == LayerType::Text)
                {
                    kind = Some(4);
                }
            } else if item.painted
                && (placed
                    || (area(intersection(shown, frame)) < 0.9 * view.width * view.height
                        && !is_bar(view, shown)))
            {
                kind = Some(1);
            }
            if let Some(kind) = kind {
                has[kind] = true;
                paint(&mut made, view, own, weight, turn);
            }
        }
        if has.iter().any(|&on| on) {
            made_frames += 1;
        }
        for (count, on) in counts.iter_mut().zip(has) {
            *count += usize::from(on);
        }
        made_area += mean(&made);
        if captioned {
            caption_frames += 1;
        }
        caption_area += mean(&said);
    }
    let all = frames as f64;
    out.time = made_frames as f64 / all;
    out.area = made_area / all;
    for (share, count) in out.kinds.iter_mut().zip(counts) {
        *share = count as f64 / all;
    }
    out.caption_time = caption_frames as f64 / all;
    out.caption_area = caption_area / all;
    out.guessed = guessed;
    out.undrawn = view.programs.is_none() && !view.program_prints.is_empty();
    out
}

/// The saved references' own measure of the same thing: each labeled moment that names "made"
/// counts (library inspire seen). Only references with labels are listed. With `composite`, a
/// moment labeled composite (a cut-out) counts too.
pub fn reference_made(refs: &[ReferenceSpec], composite: bool) -> Vec<ReferenceMade> {
    refs.iter()
        .filter(|reference| !reference.seen.is_empty())
        .map(|reference| ReferenceMade {
            id: reference.id.clone(),
            made: reference
                .seen
                .iter()
                .filter(|moment| {
                    moment.kinds.iter().any(|kind| kind == "made")
                        || (composite && moment.kinds.iter().any(|kind| kind == "composite"))
                })
                .count(),
            total: reference.seen.len(),
        })
        .collect()
}

/// The scene's made share with what check sets beside it: the references' labeled shares and,
/// when the scene has the project's deck, the cards it uses (as deck_unused counts them).
pub fn made_share(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    shown: impl Fn(&str) -> bool,
) -> MadeShare {
    let mut out = made_time(view);
    out.refs = reference_made(&ctx.seen_refs, false);
    out.deck = ctx.deck.as_ref().map(|deck| {
        let (used, unused) = crate::rules::style::deck_use(deck, ctx.style.as_ref(), shown);
        DeckUse { used, unused }
    });
    out
}

fn pct(share: f64) -> String {
    format!("{}%", (share * 100.0).round())
}

fn percent(made: usize, total: usize) -> f64 {
    if total == 0 {
        0.0
    } else {
        (made as f64 / total as f64 * 100.0).round()
    }
}

/// One line: `made: 16% of the time, 4% of the frame area (420 frames at 30 fps; footage and
/// found clips never count; by time: cutout 10%, type 5%) · captions (not made): 51% of the time,
/// 3% of the area · deck: 6 of 8 cards unused (a, b, ...) · your 2 references' made labels by eye:
/// 2 of 6 moments (33%), 5 of 6 (83%) (a time share, no area)`; "" with no frames (`madeLine`).
pub fn made_line(own: &MadeShare) -> String {
    if own.frames == 0 {
        return String::new();
    }
    let kinds: Vec<String> = MADE_KINDS
        .iter()
        .zip(own.kinds)
        .filter(|(_, share)| *share > 0.0)
        .map(|(kind, share)| format!("{kind} {}", pct(share)))
        .collect();
    let by_time = if kinds.is_empty() {
        "no lettering, drawn graphic, cut-out on a new plate, particle or matte".to_string()
    } else {
        format!("by time: {}", kinds.join(", "))
    };
    let mut line = format!(
        "made: {} of the time, {} of the frame area{} ({} frames at {} fps; footage and found clips never count; {by_time})",
        pct(own.time),
        pct(own.area),
        match (own.guessed, own.undrawn) {
            (_, true) => " (programs not drawn: a full check says when their words show)",
            (true, false) => " (thin ink at a guessed quarter of its box)",
            (false, false) => "",
        },
        own.frames,
        own.fps,
    );
    if own.caption_time > 0.0 {
        line.push_str(&format!(
            " · captions (not made): {} of the time, {} of the area",
            pct(own.caption_time),
            pct(own.caption_area)
        ));
    }
    if let Some(deck) = own
        .deck
        .as_ref()
        .filter(|deck| deck.used.len() + deck.unused.len() > 0)
    {
        let unused = &deck.unused;
        let named = if unused.is_empty() {
            String::new()
        } else {
            let first: Vec<&str> = unused.iter().take(8).map(String::as_str).collect();
            format!(
                " ({}{})",
                first.join(", "),
                if unused.len() > 8 { ", ..." } else { "" }
            )
        };
        line.push_str(&format!(
            " · deck: {} of {} cards unused{named}",
            unused.len(),
            deck.used.len() + unused.len()
        ));
    }
    if !own.refs.is_empty() {
        let shares: Vec<String> = own
            .refs
            .iter()
            .enumerate()
            .map(|(at, reference)| {
                format!(
                    "{} of {}{} ({}%)",
                    reference.made,
                    reference.total,
                    if at == 0 { " moments" } else { "" },
                    percent(reference.made, reference.total)
                )
            })
            .collect();
        line.push_str(&format!(
            " · your {} reference{} made labels by eye: {} (a time share, no area)",
            own.refs.len(),
            if own.refs.len() == 1 { "'s" } else { "s'" },
            shares.join(", ")
        ));
    }
    line
}
