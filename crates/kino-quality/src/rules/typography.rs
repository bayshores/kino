//! Typography, readability, look, and text-load rules:
//! `reading_time`, `type_min`, `hold`, `font_fallback`, `text_wrap`, `text_collision`,
//! `text_ghost`, `off_brand_font`, `default_font`, `unchosen_font`, `gradient_text`,
//! `neon_on_dark`, `pure_frame`, `gradient_banding`, `text_load`, `word_load`, `placeholder_text`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

use kino_audio_plan::captions::placeholders_in;
use kino_schema::{LayerType, Paint, VideoType};
use serde_json::json;

use crate::check_view::{
    CheckView, ViewItem, area, at_full_opacity, box_at, characters_of, hex_rgba, intersection,
    is_gradient, is_text, longest_run, luminance, max_opacity, overlap_area, paint_colors,
    recommended_hold, round_box, runs, sec, words_of,
};
use crate::rules::layout::safe_rect;
use crate::techniques::covered_at;
use crate::types::{
    CheckContext, Finding, FixSpec, Rect, ReferenceSpec, SampleRun, SeenRefMoment, Severity,
    ViewTween, quote_text,
};

const CHARS_PER_SEC: f64 = 20.0;
const MIN_READ_SEC: f64 = 20.0 / 30.0;

pub const DEFAULT_FONTS: &[&str] = &[
    "inter",
    "roboto",
    "arial",
    "helvetica",
    "helvetica neue",
    "open sans",
    "montserrat",
    "poppins",
    "lato",
    "system-ui",
    "sf pro",
    "sf pro display",
    "sf pro text",
    "segoe ui",
    "noto sans",
];

pub fn family_key(family: &str) -> String {
    family
        .split(',')
        .next()
        .unwrap_or("")
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .to_ascii_lowercase()
}

fn strings_of(item: &ViewItem) -> Vec<(String, Option<i16>)> {
    if item.counter {
        return vec![(item.text.clone().unwrap_or_default(), None)];
    }
    if let Some(texts) = &item.texts
        && !texts.is_empty()
    {
        return texts
            .iter()
            .enumerate()
            .map(|(i, s)| (s.clone(), Some(i as i16)))
            .collect();
    }
    vec![(item.text.clone().unwrap_or_default(), None)]
}

fn typed_before(view: &CheckView, item: &ViewItem, run: SampleRun) -> f64 {
    let from = view.times[run.from];
    if (run.length as f64 / view.fps) + 0.5 / view.fps < MIN_READ_SEC {
        return 0.0;
    }
    if let Some(tw) = view.tweens_of(&item.id).into_iter().find(|tw| {
        tw.kind == "in"
            && tw.unit != "layer"
            && tw.spread > 0.0
            && tw.keys.iter().any(|k| k == "opacity")
            && (tw.end - from).abs() <= 3.0 / view.fps
    }) {
        (from - tw.start).max(0.0)
    } else {
        0.0
    }
}

/// Seconds these words take to read: `max(characters / 20, 20 frames)`.
pub(crate) fn seconds_to_read(words: &str) -> f64 {
    (characters_of(words) as f64 / CHARS_PER_SEC).max(MIN_READ_SEC)
}

/// Whether the picture `item` is read over changes between two moments: something large, or
/// another text in its place, comes or goes. Words kept on past that say nothing about it.
fn moves_on(view: &CheckView, item: &ViewItem, from: f64, to: f64) -> bool {
    let (first, last) = (view.frame_at(from), view.frame_at(to));
    let place = |at: usize| box_at(item, at);
    let up = (0..view.times.len())
        .max_by(|&a, &b| item.samples.opacity[a].total_cmp(&item.samples.opacity[b]));
    let own = place(up.unwrap_or(first));
    (view.items.iter())
        .filter(|other| other.id != item.id && !other.is_mask && other.kind != LayerType::Group)
        .any(|other| {
            let on = |at: usize| other.samples.opacity[at] >= 0.3;
            (first + 1..=last)
                .filter(|&at| on(at) != on(at - 1))
                .any(|at| {
                    let there = view.visible_box_at(other, if on(at) { at } else { at - 1 });
                    if is_text(other) {
                        on(at) && overlap_area(own, there) > 0.0
                    } else {
                        view.frame_share(there) >= 0.5
                    }
                })
        })
}

/// `reading_time`: each text readable for `max(characters / 20, 20 frames)`.
pub fn reading_time(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut findings = Vec::new();
    let counts = crate::counting::Counts::of(view);
    for item in view.reading_texts() {
        if item.role.as_deref() == Some("ui") {
            continue;
        }
        for (text, text_idx) in strings_of(item) {
            if text.trim().is_empty() || counts.runs_past(item, text_idx) {
                continue;
            }
            let chars = characters_of(&text);
            let required = seconds_to_read(&text);
            let readable = view.read_runs(item, text_idx);
            let best = longest_run(&readable);
            let summed: usize = readable
                .iter()
                .filter(|r| (r.length as f64) >= 0.5 * view.fps)
                .map(|r| r.length)
                .sum();
            let measured = match best {
                Some(b) => (b.length as f64 / view.fps + typed_before(view, item, b))
                    .max(summed as f64 / view.fps),
                None => 0.0,
            };
            if measured + 0.5 / view.fps >= required {
                continue;
            }
            let short = sec(required - measured);
            let at = best.map(|b| view.times[b.from]).unwrap_or_else(|| {
                item.samples
                    .opacity
                    .iter()
                    .position(|&v| v >= 0.3)
                    .map(|i| view.times[i])
                    .unwrap_or(0.0)
            });
            let read_end = best.map_or(at, |b| view.times[b.to]);
            let read_start = best.map_or(at, |b| view.times[b.from]);
            let tweens = view.tweens_of(&item.id);
            let exit = tweens
                .iter()
                .copied()
                .filter(|tw| {
                    tw.kind != "in"
                        && (tw.kind == "out"
                            || tw.keys.iter().any(|k| k == "visible" || k == "opacity"))
                        && tw.start >= read_start
                        && tw.end >= read_end - 2.0 / view.fps
                })
                .min_by(|a, b| a.start.total_cmp(&b.start));
            let entrance = best.and_then(|b| {
                let t0 = view.times[b.from];
                tweens
                    .iter()
                    .copied()
                    .rfind(|tw| tw.end <= t0 + 2.0 / view.fps && tw.kind == "in")
            });

            let passed = item.samples.opacity.iter().enumerate();
            let passed = passed
                .filter(|(_, opacity)| **opacity >= 0.3)
                .any(|(index, _)| view.passing_at(item, index).is_some());
            let fix = if passed {
                // The camera decides how long it is seen, not its own timing.
                FixSpec::hint(format!(
                    "Keep the camera on it {short}s longer: go by slower, start farther away or turn to it, or make it larger there."
                ))
            } else {
                // Its words stay inside their layer's time and over the picture they came with.
                let own =
                    |kind: &'static str| tweens.iter().copied().filter(move |tw| tw.kind == kind);
                let later = |tw: &&ViewTween| {
                    let held = own("hide").any(|hide| {
                        hide.id != tw.id
                            && hide.start >= tw.start
                            && tw.end + short > hide.start + 1e-6
                    });
                    tw.end + short <= view.duration + 1e-6
                        && !held
                        && !moves_on(view, item, tw.start.min(read_end), tw.end + short)
                };
                let earlier = |tw: &&ViewTween| {
                    let held = own("show").any(|show| {
                        show.id != tw.id
                            && show.start <= tw.start
                            && tw.start - short < show.start - 1e-6
                    });
                    tw.start - short >= 0.0
                        && !held
                        && !moves_on(view, item, tw.start - short, tw.start)
                };
                let shown_by = own("show").rfind(|tw| tw.start <= read_start + 2.0 / view.fps);
                let ways = [
                    (exit.filter(later), short, "starts the exit", "later"),
                    (
                        entrance.filter(earlier),
                        -short,
                        "starts the entrance",
                        "earlier",
                    ),
                    (
                        own("hide").find(|tw| tw.start >= read_start).filter(later),
                        short,
                        "hides the text",
                        "later",
                    ),
                    (
                        shown_by.filter(earlier),
                        -short,
                        "shows the text",
                        "earlier",
                    ),
                ];
                let way = ways.into_iter().find_map(|(tw, by, what, when)| {
                    Some((tw?, by, format!("{what} {short}s {when}")))
                });
                match way {
                    Some((tw, by, why)) => FixSpec::Tween {
                        tween_id: tw.id.clone(),
                        item_id: item.id.clone(),
                        properties: [("start".to_string(), json!(sec(tw.start + by)))].into(),
                        auto: true,
                        why: Some(why),
                    },
                    None => FixSpec::hint(format!(
                        "It needs {short}s more, and its layer or its shot has no room for that: say it in fewer words, or give it and the picture behind it more time."
                    )),
                }
            };

            let mut f = Finding::new(
                "reading_time",
                Severity::Error,
                format!(
                    "{} \"{}\" is readable for {}s; {chars} characters need {}s (20 a second).",
                    ctx.format_item_name(Some(&item.name)),
                    quote_text(&text),
                    sec(measured),
                    sec(required)
                ),
            )
            .with_item(&item.id)
            .with_time(sec(at))
            .with_measured(format!("{}s", sec(measured)), format!("{}s", sec(required)))
            .with_fix(fix);
            if let Some(b) = best {
                f = f.with_bbox(round_box(box_at(item, b.from)));
            }
            findings.push(f);
        }
    }
    findings
}

/// `type_min`: readable size >=3% of short side (body) and >=4% (role headline).
pub fn type_min(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut findings = Vec::new();
    let (body_floor, headline_floor) = view.readable_floor();
    for item in view.reading_texts() {
        if item.role.as_deref() == Some("ui") {
            continue;
        }
        let is_headline = item.role.as_deref() == Some("headline");
        let required = if is_headline {
            headline_floor
        } else {
            body_floor
        };
        let measured = view.drawn_size(item);
        if measured + 0.5 >= required {
            continue;
        }
        let factor = required / measured.max(1.0);
        let new_font_size = (item.font_size.unwrap_or(0.0) * factor).ceil();
        let mut props = BTreeMap::new();
        props.insert("fontSize".to_string(), json!(new_font_size));
        if item.text_resize.as_deref() != Some("width-height") && item.rest_width > 0.0 {
            let grow = new_font_size / item.font_size.unwrap_or(new_font_size).max(1.0);
            let mut width = (item.rest_width * grow).ceil();
            if item.parent_id.is_none() {
                width = width.min((0.9 * view.width).floor());
            }
            if (width - item.rest_width).abs() > 0.5 {
                let anchor = match item.text_align.as_deref() {
                    Some("center") => 0.5,
                    Some("right") => 1.0,
                    _ => 0.0,
                };
                let mut x = (item.rest_x - (width - item.rest_width) * anchor).round();
                if item.parent_id.is_none() {
                    x = x.clamp(
                        (0.05 * view.width).round(),
                        (0.95 * view.width).round() - width,
                    );
                }
                props.insert("width".to_string(), json!(width));
                props.insert("x".to_string(), json!(x));
            }
            if item.text_resize.as_deref() == Some("fixed") && item.rest_height > 0.0 {
                props.insert(
                    "height".to_string(),
                    json!((item.rest_height * grow).ceil()),
                );
            }
        }
        findings.push(
            Finding::new(
                "type_min",
                Severity::Error,
                format!(
                    "{} is drawn at {}px; {} needs at least {}px ({}% of the frame short side).",
                    ctx.format_item_name(Some(&item.name)),
                    measured.round() as i32,
                    if is_headline { "the headline" } else { "text" },
                    required.round() as i32,
                    if is_headline { 4 } else { 3 }
                ),
            )
            .with_item(&item.id)
            .with_measured(
                format!("{}px", measured.round() as i32),
                format!("{}px", required.round() as i32),
            )
            .with_fix(FixSpec::Item {
                item_id: item.id.clone(),
                properties: props,
                auto: true,
                why: Some(format!("size {}", new_font_size as i32)),
            }),
        );
    }
    findings
}

/// `hold`: text held for its Clearcast recommended time.
pub fn hold(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut findings = Vec::new();
    let counts = crate::counting::Counts::of(view);
    for item in view.reading_texts() {
        if matches!(item.role.as_deref(), Some("logo" | "caption" | "ui")) {
            continue;
        }
        for (text, text_idx) in strings_of(item) {
            let wc = words_of(&text).len();
            if wc == 0 || counts.runs_past(item, text_idx) {
                continue;
            }
            let shown = longest_run(&runs(view.times.len(), |idx| {
                let ti_ok = match (text_idx, &item.samples.text_index) {
                    (Some(w), Some(arr)) => arr[idx] == w,
                    _ => true,
                };
                item.samples.opacity[idx] >= 0.5 && ti_ok
            }));
            let Some(shown) = shown else { continue };
            let measured = shown.length as f64 / view.fps + typed_before(view, item, shown);
            let required = recommended_hold(&text).min(view.duration);
            if measured + 0.5 / view.fps >= required {
                continue;
            }
            findings.push(
                Finding::new(
                    "hold",
                    Severity::Warn,
                    format!(
                        "{} \"{}\" is on screen {}s; the recommended hold for {wc} words is {}s.",
                        ctx.format_item_name(Some(&item.name)),
                        quote_text(&text),
                        sec(measured),
                        sec(required)
                    ),
                )
                .with_item(&item.id)
                .with_time(sec(view.times[shown.from]))
                .with_measured(format!("{}s", sec(measured)), format!("{}s", sec(required)))
                .with_fix(FixSpec::hint("Keep it on longer, or say less.")),
            );
        }
    }
    findings
}

/// `font_fallback`: text drawn in another family, weight, style, or missing variable axes.
pub fn font_fallback(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut by_face: BTreeMap<String, (crate::types::FontFacts, Vec<&ViewItem>, bool)> =
        BTreeMap::new();
    for item in view.reading_texts() {
        let Some(font) = &item.font else { continue };
        let fam_off = !font.same_family;
        let wt_off = (font.drawn_weight - font.weight).abs() >= 100.0;
        let st_off = font.drawn_style != font.style;
        if !fam_off && !wt_off && !st_off && !font.missing_axes.is_empty() {
            findings.push(
                Finding::new(
                    "font_fallback",
                    Severity::Error,
                    format!(
                        "{} asks for the {} axis, but the {} face loaded is not variable on it.",
                        ctx.format_item_name(Some(&item.name)),
                        font.missing_axes.join(", "),
                        font.drawn_family
                    ),
                )
                .with_item(&item.id)
                .with_items(vec![item.id.clone()])
                .with_measured(
                    format!(
                        "{} has no {} axis",
                        font.drawn_family,
                        font.missing_axes.join(", ")
                    ),
                    format!("variable {}", font.family),
                ),
            );
            continue;
        }
        if !fam_off && !wt_off && !st_off {
            continue;
        }
        let key = format!(
            "{}|{}|{}",
            family_key(&font.family),
            font.weight as i32,
            font.style
        );
        by_face
            .entry(key)
            .or_insert_with(|| (font.clone(), Vec::new(), fam_off))
            .1
            .push(item);
    }
    for (_, (font, items, fam_off)) in by_face {
        let item_ids: Vec<String> = items.iter().map(|i| i.id.clone()).collect();
        let names = items
            .iter()
            .take(4)
            .map(|i| ctx.format_item_name(Some(&i.name)))
            .collect::<Vec<_>>()
            .join(", ");
        let target_fam = if !fam_off {
            font.family.clone()
        } else if let Some(bf) = ctx.brand_fonts.first() {
            bf.clone()
        } else {
            font.drawn_family.clone()
        };
        findings.push(
            Finding::new(
                "font_fallback",
                Severity::Error,
                format!(
                    "{names} asks for {} {}, which is not loaded, so it draws in {} {}.",
                    font.family, font.weight as i32, font.drawn_family, font.drawn_weight as i32
                ),
            )
            .with_item(&items[0].id)
            .with_items(item_ids.clone())
            .with_measured(
                format!(
                    "drawn in {} {}",
                    font.drawn_family, font.drawn_weight as i32
                ),
                format!("{} {}", font.family, font.weight as i32),
            )
            .with_fix(FixSpec::Font {
                item_ids,
                family: target_fam,
                weight: Some(font.drawn_weight),
                style: Some(font.drawn_style.clone()),
                nearest: fam_off && !ctx.brand_fonts.is_empty(),
                auto: true,
                why: Some("use a loaded font face".to_string()),
            }),
        );
    }
    findings
}

/// `text_wrap`: 1-word title wrap / lone punctuation (error), 2-3 word wrap / orphan word (warn).
pub fn text_wrap(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut findings = Vec::new();
    let (safe, _) = safe_rect(view);
    for item in view.reading_texts() {
        let Some(line_sets) = &item.line_sets else {
            continue;
        };
        let Some(lines) = line_sets.first() else {
            continue;
        };
        if !lines.iter().any(|l| l.soft) {
            continue;
        }
        let words = words_of(item.text.as_deref().unwrap_or("")).len();
        let problem: Option<(Severity, String)> = if let Some(lone) =
            lines.windows(2).find_map(|w| {
                if w[0].soft
                    && !w[1].text.is_empty()
                    && w[1].text.chars().all(|c| !c.is_alphanumeric())
                {
                    Some(&w[1].text)
                } else {
                    None
                }
            }) {
            Some((Severity::Error, format!("\"{lone}\" alone on a line")))
        } else if words <= 3 {
            Some((
                if words == 1 {
                    Severity::Error
                } else {
                    Severity::Warn
                },
                format!("a {words}-word title broken over {} lines", lines.len()),
            ))
        } else {
            lines.windows(2).find_map(|w| {
                if w[0].soft
                    && !w[1].soft
                    && words_of(&w[1].text).len() == 1
                    && w[1].width <= 0.4 * w[0].width
                {
                    Some((
                        Severity::Warn,
                        format!("\"{}\" alone under \"{}\"", w[1].text, w[0].text),
                    ))
                } else {
                    None
                }
            })
        };
        let Some((severity, desc)) = problem else {
            continue;
        };
        let run = longest_run(&runs(view.times.len(), |i| at_full_opacity(item, i)));
        let Some(run) = run else { continue };
        if (run.length as f64 / view.fps) < 0.2 {
            continue;
        }
        let fix = if let Some(ww) = &item.wrap_widths {
            if item.text_resize.as_deref() != Some("width-height") && ww.one_line <= safe.width() {
                let mut props = BTreeMap::new();
                props.insert("width".to_string(), json!(ww.one_line));
                FixSpec::Item {
                    item_id: item.id.clone(),
                    properties: props,
                    auto: item.parent_id.is_none(),
                    why: Some("width fits one line".to_string()),
                }
            } else {
                FixSpec::hint("Make the text box wider or insert a balanced line break.")
            }
        } else {
            FixSpec::hint("Make the text box wider or insert a balanced line break.")
        };
        findings.push(
            Finding::new(
                "text_wrap",
                severity,
                format!(
                    "{} wraps unexpectedly: {desc}.",
                    ctx.format_item_name(Some(&item.name))
                ),
            )
            .with_item(&item.id)
            .with_span(sec(view.times[run.from]), sec(view.times[run.to]))
            .with_bbox(round_box(box_at(item, run.from)))
            .with_measured(desc, "clean line breaks")
            .with_fix(fix),
        );
    }
    findings
}

fn shares_box(a: Rect, b: Rect) -> bool {
    a.x0 <= b.x1 && b.x0 <= a.x1 && a.y0 <= b.y1 && b.y0 <= a.y1
}

/// `text_collision`: readable texts (or text and another text's plate) touching on screen.
pub fn text_collision(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let texts: Vec<&ViewItem> = view
        .reading_texts()
        .into_iter()
        .filter(|i| !i.allow_overlap)
        .collect();
    if texts.len() < 2 {
        return Vec::new();
    }
    let shapes: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|i| {
            i.painted
                && !i.is_mask
                && !matches!(
                    i.kind,
                    LayerType::Text | LayerType::Image | LayerType::Video
                )
                && !view.covers_frame(i)
        })
        .collect();
    let plates_of = |text: &ViewItem, idx: usize| -> Vec<&ViewItem> {
        let tb = box_at(text, idx);
        let sz = tb.area();
        if sz <= 0.0 {
            return Vec::new();
        }
        let chain = view.chain_of(text);
        shapes
            .iter()
            .copied()
            .filter(|sh| {
                sh.z < text.z
                    && sh.samples.opacity[idx] >= 0.3
                    && !chain.iter().any(|c| c.id == sh.id)
                    && overlap_area(box_at(sh, idx), tb) >= 0.9 * sz
                    && area(box_at(sh, idx)) <= 6.0 * sz
                    && view.frame_share(box_at(sh, idx)) <= 0.15
            })
            .collect()
    };

    let mut findings = Vec::new();
    for a in 0..texts.len() {
        for b in (a + 1)..texts.len() {
            let (one, two) = (texts[a], texts[b]);
            let run = longest_run(&runs(view.times.len(), |idx| {
                if one.samples.opacity[idx] < 0.5 || two.samples.opacity[idx] < 0.5 {
                    return false;
                }
                let b1 = box_at(one, idx);
                let b2 = box_at(two, idx);
                let shared = overlap_area(b1, b2);
                // Substantial overlap (>2%) is overlap rule's job; grazing or touching plate is text_collision
                if shared >= 0.02 * b1.area().min(b2.area()) {
                    return false;
                }
                if shared > 0.0 && shares_box(b1, b2) {
                    return true;
                }
                let p1 = plates_of(one, idx);
                let p2 = plates_of(two, idx);
                p2.iter()
                    .any(|p| !p1.iter().any(|x| x.id == p.id) && shares_box(b1, box_at(p, idx)))
                    || p1
                        .iter()
                        .any(|p| !p2.iter().any(|x| x.id == p.id) && shares_box(b2, box_at(p, idx)))
            }));
            let Some(run) = run else { continue };
            let secs = run.length as f64 / view.fps;
            let severity = if secs >= 0.2 {
                Severity::Error
            } else {
                Severity::Info
            };
            let mid_idx = (run.from + run.to) / 2;
            let b1 = box_at(one, mid_idx);
            let b2 = box_at(two, mid_idx);
            // Sort vertically so separation always pushes the upper box up and lower box down.
            let (top_item, top_b, bot_item, bot_b) = if b1.y0 <= b2.y0 {
                (one, b1, two, b2)
            } else {
                (two, b2, one, b1)
            };
            let gap = (view.drawn_size(two).max(view.drawn_size(one)) * 0.28)
                .max(12.0)
                .round();
            let margin = 0.06 * view.height;
            let down_dy = (top_b.y1 + gap - bot_b.y0).round();
            let up_dy = (bot_b.y0 - gap - top_b.y1).round();
            let can_down = bot_b.y1 + down_dy <= view.height - margin;
            let can_up = top_b.y0 + up_dy >= margin;
            let fix = if can_down {
                FixSpec::Move {
                    item_id: bot_item.id.clone(),
                    dx: 0.0,
                    dy: down_dy,
                    auto: true,
                    why: Some(format!(
                        "moved {}px below colliding text",
                        down_dy.abs() as i32
                    )),
                }
            } else if can_up {
                FixSpec::Move {
                    item_id: top_item.id.clone(),
                    dx: 0.0,
                    dy: up_dy,
                    auto: true,
                    why: Some(format!(
                        "moved {}px above colliding text",
                        up_dy.abs() as i32
                    )),
                }
            } else {
                let need = (top_b.y1 + gap - bot_b.y0).ceil();
                let max_up = (top_b.y0 - margin).max(0.0);
                let top_dy = -((need * 0.5).ceil().min(max_up));
                let bot_dy = (need + top_dy).ceil();
                if top_b.y0 + top_dy >= margin && bot_b.y1 + bot_dy <= view.height - margin {
                    FixSpec::Group {
                        changes: vec![
                            FixSpec::Move {
                                item_id: top_item.id.clone(),
                                dx: 0.0,
                                dy: top_dy,
                                auto: true,
                                why: None,
                            },
                            FixSpec::Move {
                                item_id: bot_item.id.clone(),
                                dx: 0.0,
                                dy: bot_dy,
                                auto: true,
                                why: None,
                            },
                        ],
                        auto: true,
                        push: false,
                        why: Some(
                            "separated both text boxes vertically within the frame".to_string(),
                        ),
                    }
                } else {
                    FixSpec::hint("Separate the two text boxes or stagger their timing.")
                }
            };
            findings.push(
                Finding::new(
                    "text_collision",
                    severity,
                    format!(
                        "{} touches {} from {}s to {}s, so they read as one jumbled block.",
                        ctx.format_item_name(Some(&two.name)),
                        ctx.format_item_name(Some(&one.name)),
                        sec(view.times[run.from]),
                        sec(view.times[run.to])
                    ),
                )
                .with_item(&two.id)
                .with_other(&one.id)
                .with_span(sec(view.times[run.from]), sec(view.times[run.to]))
                .with_measured(
                    format!("{}s touching", sec(secs)),
                    "a clear gap between texts",
                )
                .with_fix(fix),
            );
        }
    }
    findings
}

/// `text_ghost`: two different texts crossfading in one place for >2 frames.
pub fn text_ghost(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let texts: Vec<&ViewItem> = view
        .reading_texts()
        .into_iter()
        .filter(|i| !i.allow_overlap)
        .collect();
    if texts.len() < 2 {
        return Vec::new();
    }
    let least = 2.0 / ctx.output_fps.max(1.0);
    let mut findings = Vec::new();

    for a in 0..texts.len() {
        for b in (a + 1)..texts.len() {
            let (one, two) = (texts[a], texts[b]);
            let max_both = max_opacity(one).min(max_opacity(two));
            let run = longest_run(&runs(view.times.len(), |idx| {
                let p = one.samples.opacity[idx] as f64;
                let q = two.samples.opacity[idx] as f64;
                if p <= 0.25 || q <= 0.25 || p.min(q) >= 0.95 * max_both {
                    return false;
                }
                let t1 = one
                    .text
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                let t2 = two
                    .text
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                if t1 == t2 {
                    return false;
                }
                let s1 = one.font_size.unwrap_or(0.0) * one.samples.scale[idx] as f64;
                let s2 = two.font_size.unwrap_or(0.0) * two.samples.scale[idx] as f64;
                if (one.samples.blur[idx] as f64 > 0.1 * s1
                    && two.samples.blur[idx] as f64 > 0.1 * s2)
                    || s1.max(s2) > 1.4 * s1.min(s2).max(1e-6)
                {
                    return false;
                }
                let b1 = view.visible_box_at(one, idx);
                let b2 = view.visible_box_at(two, idx);
                let smaller = b1.area().min(b2.area());
                smaller > 0.0 && overlap_area(b1, b2) > 0.3 * smaller
            }));
            let Some(run) = run else { continue };
            if (run.length as f64 / view.fps) <= least + 1e-6 {
                continue;
            }
            let first_one = one
                .samples
                .opacity
                .iter()
                .position(|&v| v > 0.25)
                .unwrap_or(0);
            let first_two = two
                .samples
                .opacity
                .iter()
                .position(|&v| v > 0.25)
                .unwrap_or(0);
            let (outgoing, incoming) =
                if first_one < first_two || (first_one == first_two && one.z <= two.z) {
                    (one, two)
                } else {
                    (two, one)
                };
            let mut gone = run.to + 1;
            while gone < view.times.len() && outgoing.samples.opacity[gone] > 0.05 {
                gone += 1;
            }
            let has_in = view
                .tweens_of(&incoming.id)
                .iter()
                .any(|tw| tw.kind == "in");
            let fix = if gone < view.times.len() && has_in {
                FixSpec::Retime {
                    item_id: incoming.id.clone(),
                    start: Some(sec(view.times[gone])),
                    end: None,
                    auto: true,
                    why: Some(format!(
                        "start entrance at {}s after old text is gone",
                        sec(view.times[gone])
                    )),
                }
            } else {
                FixSpec::hint("Stagger them so the old text is gone before the new one fades in.")
            };
            let inter = intersection(
                view.visible_box_at(outgoing, run.from),
                view.visible_box_at(incoming, run.from),
            );
            findings.push(
                Finding::new(
                    "text_ghost",
                    Severity::Error,
                    format!(
                        "{} fades out while {} fades in on top of it from {}s to {}s, so their letters mix into a ghost word.",
                        ctx.format_item_name(Some(&outgoing.name)),
                        ctx.format_item_name(Some(&incoming.name)),
                        sec(view.times[run.from]),
                        sec(view.times[run.to])
                    ),
                )
                .with_item(&incoming.id)
                .with_other(&outgoing.id)
                .with_span(sec(view.times[run.from]), sec(view.times[run.to]))
                .with_bbox(round_box(inter))
                .with_measured(
                    format!("{}s both seen in one place", sec(run.length as f64 / view.fps)),
                    "one text gone before the next shows there",
                )
                .with_fix(fix),
            );
        }
    }
    findings
}

/// `off_brand_font`: text uses brand fonts, or with no brand at most 2 type families.
pub fn off_brand_font(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let texts = view.reading_texts();
    if texts.is_empty() {
        return Vec::new();
    }
    let mut families: BTreeMap<String, (String, Vec<&ViewItem>)> = BTreeMap::new();
    for item in texts {
        let fam = item.font_family.as_deref().unwrap_or("Inter");
        families
            .entry(family_key(fam))
            .or_insert_with(|| (fam.to_string(), Vec::new()))
            .1
            .push(item);
    }
    let mut findings = Vec::new();
    if !ctx.brand_fonts.is_empty() {
        let allowed: HashSet<String> = ctx.brand_fonts.iter().map(|f| family_key(f)).collect();
        let heads: HashSet<&str> = view
            .headlines()
            .into_iter()
            .map(|i| i.id.as_str())
            .collect();
        for (k, (fam, items)) in families {
            if allowed.contains(&k) {
                continue;
            }
            let target = if items.iter().any(|i| heads.contains(i.id.as_str())) {
                ctx.brand_fonts[0].clone()
            } else {
                ctx.brand_fonts
                    .get(1)
                    .cloned()
                    .unwrap_or_else(|| ctx.brand_fonts[0].clone())
            };
            let ids: Vec<String> = items.iter().map(|i| i.id.clone()).collect();
            findings.push(
                Finding::new(
                    "off_brand_font",
                    Severity::Warn,
                    format!(
                        "{} text layer(s) use {fam}; the brand's fonts are {}.",
                        items.len(),
                        ctx.brand_fonts.join(" and ")
                    ),
                )
                .with_item(&items[0].id)
                .with_items(ids.clone())
                .with_measured(fam, ctx.brand_fonts.join(" or "))
                .with_fix(FixSpec::Font {
                    item_ids: ids,
                    family: target.clone(),
                    weight: None,
                    style: None,
                    nearest: true,
                    auto: true,
                    why: Some(format!("brand font {target}")),
                }),
            );
        }
        return findings;
    }

    if families.len() < 3 {
        return Vec::new();
    }
    let mut ranked: Vec<(String, Vec<&ViewItem>)> = families.into_values().collect();
    ranked.sort_by_key(|e| std::cmp::Reverse(e.1.len()));
    let main_fam = ranked[0].0.clone();
    let second_fam = ranked[1].0.clone();
    for (fam, items) in ranked.into_iter().skip(2) {
        let ids: Vec<String> = items.iter().map(|i| i.id.clone()).collect();
        findings.push(
            Finding::new(
                "off_brand_font",
                Severity::Warn,
                format!(
                    "{} uses {fam}, a third typeface next to {main_fam} and {second_fam}.",
                    ctx.format_item_name(Some(&items[0].name))
                ),
            )
            .with_item(&items[0].id)
            .with_items(ids.clone())
            .with_measured(fam, "1 or 2 families")
            .with_fix(FixSpec::Font {
                item_ids: ids,
                family: main_fam.clone(),
                weight: None,
                style: None,
                nearest: false,
                auto: false,
                why: Some("main typeface".to_string()),
            }),
        );
    }
    findings
}

/// Negation words regex (`\b` is an ASCII word boundary).
fn negated() -> &'static regex::Regex {
    static NEGATED: OnceLock<regex::Regex> = OnceLock::new();
    NEGATED.get_or_init(|| {
        regex::Regex::new(
            r"(?i)(?-u:\b)(no|not|never|avoid|avoids|don'?t|doesn'?t|without|nothing)(?-u:\b)",
        )
        .expect("negations compile")
    })
}

fn family_pattern(family: &str) -> regex::Regex {
    regex::Regex::new(&format!(
        "(^|[^a-z]){}([^a-z]|$)",
        regex::escape(&family.to_lowercase())
    ))
    .expect("family pattern compiles")
}

/// The families check searches a choice for (`[...DEFAULT_FONTS, ...KINO_OWN]`), lowercased, with
/// their patterns built once.
fn searched_families() -> &'static [(String, regex::Regex)] {
    static SEARCHED: OnceLock<Vec<(String, regex::Regex)>> = OnceLock::new();
    SEARCHED.get_or_init(|| {
        let mut out: Vec<(String, regex::Regex)> = Vec::new();
        for family in DEFAULT_FONTS
            .iter()
            .map(|f| f.to_string())
            .chain(kino_own().iter().cloned())
        {
            if !out.iter().any(|(f, _)| *f == family) {
                let pattern = family_pattern(&family);
                out.push((family, pattern));
            }
        }
        out
    })
}

/// kino's own families, lowercased (`KINO_OWN`: the treatment and kind pairs, the looks' fonts and
/// the bundled serif). One of these is kino's pick unless a reference's moment or the brief chose it.
pub fn kino_own() -> &'static [String] {
    static OWN: OnceLock<Vec<String>> = OnceLock::new();
    OWN.get_or_init(|| {
        kino_blocks::footage_plan::treatments::kino_own_families()
            .into_iter()
            .map(|family| family.to_lowercase())
            .collect()
    })
}

fn names_with(lower: &str, pattern: &regex::Regex) -> bool {
    // Like the JS exec loop: a match takes its trailing letter boundary, so the next match starts after it.
    pattern.captures_iter(lower).any(|found| {
        let end = found.get(1).map_or(0, |m| m.end());
        let clause = lower[..end]
            .rsplit(['.', '!', '?', ';', ',', '\n'])
            .next()
            .unwrap_or("");
        !negated().is_match(clause)
    })
}

/// True when `text` names the font `family` somewhere not after a no, not, never or avoid in its
/// clause: "no Space Mono" and "heavy condensed, not Space
/// Mono" do not name it; "use Anton, not Mono" names Anton.
pub fn names_family(text: &str, family: &str) -> bool {
    names_with(&text.to_lowercase(), &family_pattern(family))
}

/// The families a choice names (`chosenFamilies`): the spec's font per role, and a family a line
/// that points at a reference moment, the spec's type direction or the person's words name. The
/// person's "never" field and a negated mention name nothing. `strict` (kino's own families): a line
/// counts only when its ref is one of the project's saved references, and the spec's fonts only when
/// they are the person's own (an agent's guessed fonts choose nothing).
pub(crate) fn chosen_families(ctx: &CheckContext<'_>, strict: bool) -> HashSet<String> {
    let mut chosen: HashSet<String> = HashSet::new();
    let style = ctx.style.as_ref();
    if let Some(style) = style
        && (!strict || style.fonts_backed)
    {
        for face in style.fonts.values() {
            let family = match face {
                serde_json::Value::String(s) => family_key(s),
                other => family_key(other.get("family").and_then(|x| x.as_str()).unwrap_or("")),
            };
            if !family.is_empty() {
                chosen.insert(family);
            }
        }
    }
    let saved: HashSet<&str> = ctx.saved_ref_ids.iter().map(String::as_str).collect();
    let mut said: Vec<String> = Vec::new();
    if let Some(style) = style {
        for line in &style.reference_lines {
            let reference = line.r#ref.as_deref().unwrap_or("null");
            if !strict || saved.contains(reference.trim().split('@').next().unwrap_or("")) {
                said.push(line.text.to_lowercase());
            }
        }
        said.push(style.r#type.as_deref().unwrap_or("").to_lowercase());
    }
    for ask in ctx.asks.iter().filter(|ask| ask.field != "never") {
        said.push(ask.text.to_lowercase());
    }
    for (family, pattern) in searched_families() {
        if said.iter().any(|text| names_with(text, pattern)) {
            chosen.insert(family.clone());
        }
    }
    chosen
}

/// The words of the first type label saved on a reference (`typeLabelWords`): the first five
/// words of the earliest moment labeled type that has words, else "".
fn type_label_words(refs: &[ReferenceSpec]) -> String {
    for reference in refs {
        let mut seen: Vec<&SeenRefMoment> = reference.seen.iter().collect();
        seen.sort_by(|a, b| a.at.total_cmp(&b.at));
        if let Some(words) = seen
            .into_iter()
            .filter(|moment| moment.kinds.iter().any(|kind| kind == "type"))
            .map(|moment| label_words(moment.words.as_deref().unwrap_or("")))
            .find(|words| !words.is_empty())
        {
            return words;
        }
    }
    String::new()
}

/// Normalizes a label to its first five plain words (letters, digits, spaces, apostrophes, hyphens).
fn label_words(words: &str) -> String {
    let kept: String = words
        .chars()
        .map(|c| {
            if c.is_alphabetic() || c.is_numeric() || c.is_whitespace() || c == '\'' || c == '-' {
                c
            } else {
                ' '
            }
        })
        .collect();
    kept.split_whitespace()
        .take(5)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The first moment a saved reference labeled type, `(id, at)` (`typedMoment`): default_font's fix
/// points at it, and unchosen_font stays quiet for it.
fn typed_moment<'c>(ctx: &'c CheckContext<'_>) -> Option<(&'c str, f64)> {
    let mut first: Option<(&str, f64)> = None;
    for reference in &ctx.seen_refs {
        for moment in &reference.seen {
            if moment.kinds.iter().any(|kind| kind == "type")
                && first.is_none_or(|(_, at)| moment.at < at)
            {
                first = Some((reference.id.as_str(), moment.at));
            }
        }
    }
    first
}

/// A number as JS writes it in a template (`${1.5}` is 1.5, `${2}` is 2).
pub(super) fn js_number(value: f64) -> String {
    serde_json::Number::from_f64(value)
        .map(|n| {
            let text = n.to_string();
            text.strip_suffix(".0").map(str::to_string).unwrap_or(text)
        })
        .unwrap_or_else(|| "null".to_string())
}

fn by_family<'v>(
    items: impl Iterator<Item = &'v ViewItem>,
    mut keep: impl FnMut(&str, &ViewItem) -> bool,
) -> Vec<(String, Vec<&'v ViewItem>)> {
    let mut groups: Vec<(String, Vec<&'v ViewItem>)> = Vec::new();
    for item in items {
        let family = family_key(item.font_family.as_deref().unwrap_or("Inter"));
        if !keep(&family, item) {
            continue;
        }
        match groups.iter_mut().find(|(f, _)| *f == family) {
            Some((_, group)) => group.push(item),
            None => groups.push((family, vec![item])),
        }
    }
    groups
}

/// `default_font`: a common default font that no reference, style spec or brand chose, or one of
/// kino's own families that no saved reference's moment or the person's words chose.
pub fn default_font(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    // The fonts search is filled with the words of the first type label the agent saved on a reference.
    let type_words = type_label_words(&ctx.seen_refs);
    let search = (!type_words.is_empty()).then(|| json!(type_words).to_string());
    let mut named = chosen_families(ctx, false);
    named.extend(ctx.brand_fonts.iter().map(|f| family_key(f)));
    let chosen = chosen_families(ctx, true);
    let with_refs = ctx.saved_ref_count > 0;
    let own_list = kino_own();
    let is_own = |family: &str| own_list.iter().any(|f| f == family);
    let is_default = |family: &str| DEFAULT_FONTS.contains(&family);
    let groups = by_family(view.reading_texts().into_iter(), |family, _| {
        // A common default font is chosen by the brand too; one of kino's own families (pairs,
        // looks, the bundled serif) only by a reference or the person, and only matters once the
        // project saved references.
        let own = is_own(family) && !is_default(family) && with_refs;
        let skip = if own {
            chosen.contains(family)
        } else {
            !is_default(family) || named.contains(family)
        };
        !skip
    });
    let typed = typed_moment(ctx);
    groups
        .into_iter()
        .map(|(family, items)| {
            let n = items.len();
            let name = items[0].font_family.as_deref().unwrap_or("Inter");
            let names = items
                .iter()
                .take(3)
                .map(|i| ctx.format_item_name(Some(&i.name)))
                .collect::<Vec<_>>()
                .join(", ");
            let list = format!(
                "{n} text layer{} ({names}) use{} {name}",
                if n == 1 { "" } else { "s" },
                if n == 1 { "s" } else { "" }
            );
            let own = is_own(&family) && with_refs;
            // With a saved reference, the fonts like call measures its lettering: at the moment
            // labeled type when there is one.
            let like = match typed {
                Some((id, at)) => format!(
                    " library {{topic:\"fonts\", like:\"{id}\", t:{}, region:[x,y,w,h]}} ranks faces by the lettering there.",
                    js_number(at)
                ),
                None if with_refs => " library {topic:\"fonts\", like:\"<saved reference id>\", t:<seconds>, region:[x,y,w,h]} ranks faces by the lettering at that moment.".to_string(),
                None => String::new(),
            };
            let message = if own {
                format!("{list} from kino's own fonts; no reference or your words chose it.")
            } else {
                format!("{list}, a common default font that no reference, style spec or brand chose.")
            };
            let text = if own {
                format!(
                    "library {{topic:\"fonts\", search:{}}}, then set_font {{layerIds, family, weight}}; to keep {name}: notes {{action:\"brief\", fields:{{style:{{lines:[{{text:\"{name} titles\", ref:\"<saved reference id>\", at:<seconds>}}]}}}}}} (a line at a moment of a saved reference that shows it).{like}",
                    search.as_deref().unwrap_or("\"<the type your reference strip shows, e.g. condensed bold sans>\"")
                )
            } else {
                let lead = match &search {
                    Some(search) => format!(
                        "library {{topic:\"fonts\", search:{search}}} lists fonts like your references' type; then t"
                    ),
                    None => "T".to_string(),
                };
                format!(
                    "{lead}ake the typeface from your references (notes brief: style fonts), or set {name} there if a reference or the brand chose it.{like}"
                )
            };
            let call = search.as_ref().map(|_| {
                json!({"tool": "library", "input": {"topic": "fonts", "search": type_words}})
            });
            Finding::new("default_font", Severity::Warn, message)
                .with_item(&items[0].id)
                .with_items(items.iter().map(|i| i.id.clone()).collect())
                .with_measured(name, "a chosen font")
                .with_fix(FixSpec::Hint { text, call })
        })
        .collect()
}

/// `unchosen_font`: advice for display text set in a default sans nothing chose.
pub fn unchosen_font(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if typed_moment(ctx).is_some() {
        return Vec::new();
    }
    let mut chosen = chosen_families(ctx, false);
    chosen.extend(ctx.brand_fonts.iter().map(|f| family_key(f)));
    let shorter = view.width.min(view.height);
    let groups = by_family(view.reading_texts().into_iter(), |family, item| {
        DEFAULT_FONTS.contains(&family)
            && !chosen.contains(family)
            && view.drawn_size(item) >= 0.06 * shorter
    });
    if groups.is_empty() {
        return Vec::new();
    }
    // The brief's words (not its "never" line) and the style spec's type, quote and idea.
    let mut words: Vec<&str> = ctx
        .asks
        .iter()
        .filter(|ask| ask.field != "never")
        .map(|ask| ask.text.as_str())
        .collect();
    if let Some(style) = ctx.style.as_ref() {
        words.extend(
            [&style.r#type, &style.quote, &style.idea]
                .into_iter()
                .flatten()
                .map(String::as_str),
        );
    }
    let kinds = tone_classes(&words);
    groups.into_iter().map(|(family, items)| {
            let mut avoid = vec![family];
            avoid.extend(DEFAULT_FONTS.iter().map(|f| f.to_string()));
            let offers = type_offers(&kinds, &avoid);
            let name = items[0].font_family.as_deref().unwrap_or("Inter");
            let list = items
                .iter()
                .take(3)
                .map(|i| ctx.format_item_name(Some(&i.name)))
                .collect::<Vec<_>>()
                .join(", ");
            let verb = if items.len() == 1 { "is" } else { "are" };
            let faces = offers
                .iter()
                .map(|(family, kind)| format!("{family} ({kind})"))
                .collect::<Vec<_>>()
                .join(", ");
            let first = offers.first().map(|(family, _)| family.as_str()).unwrap_or("");
            let mut finding = Finding::new(
                "unchosen_font",
                Severity::Info,
                format!("{list} {verb} set in {name}, a default sans nothing in the brief chose. For this brief's words, faces to try: {faces}."),
            )
            .with_item(&items[0].id)
            .with_items(items.iter().map(|i| i.id.clone()).collect())
            .with_measured(name, "a chosen face")
            .with_fix(FixSpec::hint(format!(
                "set_font {{layerIds, family:\"{first}\"}}; library {{topic:\"fonts\", search:\"{}\"}} lists more of that kind. Keep {name} if it is the right call: this is advice, not a gate.",
                kinds.first().map(String::as_str).unwrap_or("")
            )));
            finding.kinds = kinds.clone();
            finding.offers = offers;
            finding
        })
        .collect()
}

// Maps brief tone keywords to suitable typeface classes (best fit first) and sample faces to try.
const TONES: [(&str, [&str; 3]); 10] = [
    (
        r"(?i)\b(luxur\w*|elegan\w*|fashion\w*|editorial|magazine|refined|premium|upscale|couture|boutique|poetic|literary|wedding|gallery|museum|art(?:ist|isan)?)\b",
        ["editorial-serif", "grotesk", "caps"],
    ),
    (
        r"(?i)\b(tech\w*|cyber\w*|futur\w*|sci-?fi|game|gaming|arcade|terminal|code|coding|developer|dev|hacker|software|api|data|ai)\b",
        ["mono", "techno", "pixel"],
    ),
    (
        r"(?i)\b(retro|8-?bit|pixel\w*|vhs|synth\w*|vaporwave)\b",
        ["pixel", "mono", "techno"],
    ),
    (
        r"(?i)\b(play\w*|fun|kids?|child\w*|friendly|bubbly|cute|cheerful|candy)\b",
        ["rounded", "quirky", "geometric"],
    ),
    (
        r"(?i)\b(bold|loud|hype|sports?|athlet\w*|energ\w*|aggressive|streetwear|fast|racing|trailer|impact|punchy|intense)\b",
        ["condensed", "heavy", "extended"],
    ),
    (
        r"(?i)\b(vintage|classic|heritage|book\w*|novel|history|historic\w*|traditional|newspaper|journal\w*)\b",
        ["editorial-serif", "serif", "slab"],
    ),
    (
        r"(?i)\b(dark|metal|goth\w*|medieval|horror|gritty|dread|occult|ritual)\b",
        ["blackletter", "display", "heavy"],
    ),
    (
        r"(?i)\b(punk|raw|brutal\w*|underground|zine|diy|rebel\w*|chaotic|weird|strange|experimental|avant-?garde)\b",
        ["quirky", "grotesk", "heavy"],
    ),
    (
        r"(?i)\b(minimal\w*|clean|calm|quiet|modern|simple|swiss|corporate|trust\w*|serious)\b",
        ["grotesk", "geometric", "editorial-serif"],
    ),
    (
        r"(?i)\b(warm|organic|natural|handmade|craft\w*|cozy|personal|human|food|coffee)\b",
        ["quirky", "editorial-serif", "rounded"],
    ),
];

/// With no tone word at all: three different voices, so the offer is a real choice.
const NEUTRAL: [&str; 3] = ["grotesk", "editorial-serif", "mono"];

/// Faces of each kind, the foundry ones first (CLASS_OFFERS).
const CLASS_OFFERS: [(&str, &[&str]); 16] = [
    (
        "editorial-serif",
        &[
            "Mazius Display",
            "Ortica",
            "Instrument Serif",
            "Fraunces",
            "Newsreader",
        ],
    ),
    (
        "serif",
        &["Sneaky Times", "Newsreader", "Libre Caslon Text"],
    ),
    (
        "grotesk",
        &[
            "Apfel Grotezk",
            "Ronzino",
            "Schibsted Grotesk",
            "Space Grotesk",
        ],
    ),
    ("geometric", &["Ribes", "Jost", "Urbanist"]),
    (
        "condensed",
        &[
            "Commune Nuit Debout",
            "Aujournuit Condensed",
            "Bebas Neue",
            "Big Shoulders Display",
        ],
    ),
    ("heavy", &["Typefesse", "Trickster", "Archivo Black"]),
    (
        "extended",
        &["Mattone", "Sporting Grotesque", "Syncopate", "Unbounded"],
    ),
    (
        "mono",
        &[
            "Departure Mono",
            "Commit Mono",
            "Necto Mono",
            "JetBrains Mono",
        ],
    ),
    ("pixel", &["Borges Pixel", "Departure Mono", "Silkscreen"]),
    ("techno", &["Lment", "Oxanium", "Chakra Petch"]),
    ("blackletter", &["Pirata One", "UnifrakturCook"]),
    ("rounded", &["Nunito", "Fredoka", "Quicksand"]),
    ("quirky", &["Format 1452", "Runic Sans", "Apfel Grotezk"]),
    ("display", &["Daubenton", "Halibut", "Coconat"]),
    ("slab", &["Boeticher", "Zilla Slab", "Roboto Slab"]),
    ("caps", &["Daubenton", "Boeticher"]),
];

/// The kinds of face a brief's words point to, best first, always 3 (toneClasses).
pub fn tone_classes(texts: &[&str]) -> Vec<String> {
    static PATTERNS: OnceLock<Vec<regex::Regex>> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        TONES
            .iter()
            .filter_map(|(pattern, _)| regex::Regex::new(pattern).ok())
            .collect()
    });
    let text = texts.join("\n");
    let mut scores: Vec<(&str, usize)> = Vec::new();
    for (pattern, (_, classes)) in patterns.iter().zip(TONES.iter()) {
        let hits = pattern.find_iter(&text).count();
        if hits == 0 {
            continue;
        }
        for (position, kind) in classes.iter().enumerate() {
            match scores.iter_mut().find(|(seen, _)| seen == kind) {
                Some(entry) => entry.1 += hits * (3 - position),
                None => scores.push((kind, hits * (3 - position))),
            }
        }
    }
    scores.sort_by_key(|(_, score)| std::cmp::Reverse(*score));
    let mut kinds: Vec<String> = Vec::new();
    for kind in scores.iter().map(|(kind, _)| *kind).chain(NEUTRAL) {
        if !kinds.iter().any(|seen| seen == kind) {
            kinds.push(kind.to_string());
        }
    }
    kinds.truncate(3);
    kinds
}

/// One named face per kind, never one the text already uses: (family, kind), in the kinds' order
/// (typeOffers).
pub fn type_offers(kinds: &[String], avoid: &[String]) -> Vec<(String, String)> {
    let mut skip: Vec<String> = avoid.iter().map(|name| name.to_lowercase()).collect();
    let mut offers = Vec::new();
    for kind in kinds {
        let faces = CLASS_OFFERS
            .iter()
            .find(|(name, _)| name == kind)
            .map(|(_, faces)| *faces)
            .unwrap_or(&[]);
        let Some(family) = faces
            .iter()
            .find(|name| !skip.contains(&name.to_lowercase()))
        else {
            continue;
        };
        skip.push(family.to_lowercase());
        offers.push((family.to_string(), kind.clone()));
    }
    offers
}

fn hsl_of(color: &str) -> Option<(f64, f64, f64)> {
    let rgba = hex_rgba(color)?;
    let (r, g, b) = (
        rgba[0] as f64 / 255.0,
        rgba[1] as f64 / 255.0,
        rgba[2] as f64 / 255.0,
    );
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    let d = max - min;
    if d == 0.0 {
        return Some((0.0, 0.0, l));
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let mut h = if max == r {
        ((g - b) / d) % 6.0
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    h = (h * 60.0 + 360.0) % 360.0;
    Some((h, s, l))
}

fn is_neon(color: &str) -> bool {
    let Some((h, s, l)) = hsl_of(color) else {
        return false;
    };
    if s < 0.7 || !(0.4..=0.7).contains(&l) {
        return false;
    }
    (170.0..=200.0).contains(&h) || (225.0..=290.0).contains(&h)
}

fn backdrops(view: &CheckView) -> Vec<(&Paint, Option<&ViewItem>)> {
    let mut list: Vec<(&Paint, Option<&ViewItem>)> = Vec::new();
    if let Some(bg) = &view.background {
        let already = view
            .items
            .iter()
            .any(|i| i.fill.as_ref() == Some(bg) && view.covers_frame(i));
        if !already {
            list.push((bg, None));
        }
    }
    for item in &view.items {
        if !item.is_mask
            && !matches!(item.kind, LayerType::Image | LayerType::Video)
            && view.covers_frame(item)
            && let Some(fill) = &item.fill
        {
            list.push((fill, Some(item)));
        }
    }
    list
}

/// `gradient_text`: no gradient text.
pub fn gradient_text(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    view.reading_texts()
        .into_iter()
        .filter(|i| i.fill.as_ref().is_some_and(is_gradient) && i.move_id.is_none())
        .map(|item| {
            let first_color = paint_colors(item.fill.as_ref())
                .into_iter()
                .next()
                .unwrap_or_else(|| "#ffffff".to_string());
            let mut props = BTreeMap::new();
            props.insert("fill".to_string(), json!(first_color));
            Finding::new(
                "gradient_text",
                Severity::Warn,
                format!(
                    "{} has gradient-filled text, a common generic look that also lowers contrast.",
                    ctx.format_item_name(Some(&item.name))
                ),
            )
            .with_item(&item.id)
            .with_measured("gradient fill", "solid text color")
            .with_fix(FixSpec::Item {
                item_id: item.id.clone(),
                properties: props,
                auto: false,
                why: Some("replace gradient fill with solid color".to_string()),
            })
        })
        .collect()
}

/// `neon_on_dark`: no neon cyan or purple-blue on near-black.
pub fn neon_on_dark(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let dark = backdrops(view).into_iter().any(|(paint, _)| {
        let cols: Vec<[u8; 4]> = paint_colors(Some(paint))
            .iter()
            .filter_map(|c| hex_rgba(c))
            .collect();
        if cols.is_empty() {
            return false;
        }
        let mean = cols
            .iter()
            .map(|c| luminance([c[0], c[1], c[2]]))
            .sum::<f64>()
            / cols.len() as f64;
        mean < 0.05
    });
    if !dark {
        return Vec::new();
    }
    let mut neon_colors: Vec<String> = Vec::new();
    let mut first_item: Option<&ViewItem> = None;
    for item in &view.items {
        if item.is_mask {
            continue;
        }
        let mut cols = paint_colors(item.fill.as_ref());
        if let Some(sh) = &item.shadow
            && let Some(sc) = &sh.color
        {
            cols.push(sc.clone());
        }
        for c in cols {
            if is_neon(&c) {
                let norm: String = c.to_ascii_lowercase().chars().take(7).collect();
                if !neon_colors.contains(&norm) {
                    neon_colors.push(norm);
                }
                if first_item.is_none() {
                    first_item = Some(item);
                }
            }
        }
    }
    let Some(first) = first_item else {
        return Vec::new();
    };
    vec![
        Finding::new(
            "neon_on_dark",
            Severity::Warn,
            format!(
                "\"{}\" uses neon {} on a near-black background, the common \"hacker\" dark look.",
                view.scene_name,
                neon_colors
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )
        .with_item(&first.id)
        .with_measured(neon_colors.join(", "), "not neon on near-black")
        .with_fix(FixSpec::hint(
            "Use a warmer or less saturated accent, or a lighter background.",
        )),
    ]
}

/// `pure_frame`: no full frames of pure `#000000` or `#ffffff`.
pub fn pure_frame(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (paint, item) in backdrops(view) {
        let Paint::Solid(hex) = paint else { continue };
        if let Some(it) = item
            && let Some(mid) = &it.move_id
            && view
                .moves
                .iter()
                .any(|m| m.id == *mid && m.name == "flash" && m.settings.contains_key("frames"))
        {
            continue;
        }
        let Some(rgba) = hex_rgba(hex) else { continue };
        if rgba[3] < 255 {
            continue;
        }
        let black = rgba[0] == 0 && rgba[1] == 0 && rgba[2] == 0;
        let white = rgba[0] == 255 && rgba[1] == 255 && rgba[2] == 255;
        if !black && !white {
            continue;
        }
        if item.is_none()
            && view.items.iter().any(|other| {
                other.opaque
                    && view.covers_frame(other)
                    && other.samples.opacity.iter().all(|&v| v >= 0.99)
            })
        {
            continue;
        }
        let better = if black { "#0b0b0c" } else { "#fafaf7" };
        let fix = if let Some(it) = item {
            if it.source.scene_background {
                let mut props = BTreeMap::new();
                props.insert("background".to_string(), json!(better));
                FixSpec::Scene {
                    properties: props,
                    auto: true,
                }
            } else {
                let mut props = BTreeMap::new();
                props.insert("fill".to_string(), json!(better));
                FixSpec::Item {
                    item_id: it.id.clone(),
                    properties: props,
                    auto: true,
                    why: Some(format!(
                        "use off-{} ({better})",
                        if black { "black" } else { "white" }
                    )),
                }
            }
        } else {
            let mut props = BTreeMap::new();
            props.insert("background".to_string(), json!(better));
            FixSpec::Scene {
                properties: props,
                auto: true,
            }
        };
        let mut f = Finding::new(
            "pure_frame",
            Severity::Warn,
            format!(
                "{} fills the frame with pure {}, which looks flat and {} on most screens.",
                item.map_or_else(
                    || format!("\"{}\"'s background", view.scene_name),
                    |i| ctx.format_item_name(Some(&i.name))
                ),
                if black { "black" } else { "white" },
                if black { "crushes" } else { "glares" }
            ),
        )
        .with_measured(
            if black { "#000000" } else { "#ffffff" },
            "off-black or off-white",
        )
        .with_fix(fix);
        if let Some(it) = item {
            f = f.with_item(&it.id);
        }
        findings.push(f);
    }
    findings
}

/// `gradient_banding`: dark full-frame gradient warning (info advice).
pub fn gradient_banding(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (paint, item) in backdrops(view) {
        if !is_gradient(paint) {
            continue;
        }
        let cols: Vec<[u8; 4]> = paint_colors(Some(paint))
            .iter()
            .filter_map(|c| hex_rgba(c))
            .collect();
        if cols.len() < 2 {
            continue;
        }
        let max_lum = cols
            .iter()
            .map(|c| luminance([c[0], c[1], c[2]]))
            .fold(0.0_f64, f64::max);
        let distinct: HashSet<[u8; 3]> = cols.iter().map(|c| [c[0], c[1], c[2]]).collect();
        if max_lum >= 0.2 || distinct.len() < 2 {
            continue;
        }
        let mut f = Finding::new(
            "gradient_banding",
            Severity::Info,
            format!(
                "{} is a dark gradient across the whole frame, so it shows bands in 8-bit color wherever it is not dithered.",
                item.map_or_else(
                    || format!("\"{}\"'s background", view.scene_name),
                    |i| ctx.format_item_name(Some(&i.name))
                )
            ),
        )
        .with_measured("dark full-frame gradient", "dithered or solid")
        .with_fix(FixSpec::hint(
            "Use a solid color, a lighter gradient, or a gradient across a smaller area.",
        ));
        if let Some(it) = item {
            f = f.with_item(&it.id);
        }
        findings.push(f);
    }
    findings
}

/// `text_load`: concurrent reading demand >24 chars/s for >=1s, or >2 separate text blocks over footage >=1.5s.
pub fn text_load(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let texts: Vec<&ViewItem> = view
        .reading_texts()
        .into_iter()
        .filter(|i| {
            i.role.as_deref() != Some("logo")
                && !words_of(i.text.as_deref().unwrap_or("")).is_empty()
        })
        .collect();
    if texts.len() < 2 {
        return Vec::new();
    }
    let sections = view.sections();
    let end_card = sections
        .last()
        .filter(|s| sections.len() > 1 && s.start >= view.duration * 0.5)
        .map_or(f64::INFINITY, |s| s.start);

    let mut demand: Vec<Vec<(&ViewItem, f64)>> = vec![Vec::new(); view.times.len()];
    for &item in &texts {
        for (text, ti) in strings_of(item) {
            let chars = characters_of(&text);
            if chars == 0 {
                continue;
            }
            for run in view.readable_runs(item, ti) {
                if run.length < 2 {
                    continue;
                }
                let rate = chars as f64 / (run.length as f64 / view.fps);
                for slot in demand.iter_mut().take(run.to + 1).skip(run.from) {
                    slot.push((item, rate));
                }
            }
        }
    }

    let mut findings = Vec::new();
    let over_runs = runs(view.times.len(), |idx| {
        view.times[idx] < end_card
            && demand[idx].len() >= 2
            && demand[idx].iter().map(|e| e.1).sum::<f64>() > 24.0
    });
    for run in over_runs {
        if (run.length as f64) < view.fps {
            continue;
        }
        let peak = (run.from..=run.to)
            .max_by(|&a, &b| {
                let sa: f64 = demand[a].iter().map(|e| e.1).sum();
                let sb: f64 = demand[b].iter().map(|e| e.1).sum();
                sa.total_cmp(&sb)
            })
            .unwrap_or(run.from);
        let peak_rate: f64 = demand[peak].iter().map(|e| e.1).sum();
        let top_item = demand[peak]
            .iter()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|e| e.0);
        let mut f = Finding::new(
            "text_load",
            Severity::Warn,
            format!(
                "Too much to read from {} s: {} texts ask for {} characters a second together.",
                sec(view.times[run.from]),
                demand[peak].len(),
                peak_rate.round() as i32
            ),
        )
        .with_time(sec(view.times[run.from]))
        .with_measured(
            format!("{} chars/s for {} s", peak_rate.round() as i32, sec(run.length as f64 / view.fps)),
            "at most 24 characters a second",
        )
        .with_fix(FixSpec::hint(
            "Drop a line the voice or picture already says, merge two lines, or stagger their timing.",
        ));
        if let Some(it) = top_item {
            f = f.with_item(&it.id);
        }
        findings.push(f);
    }

    // Separate texts over footage (>2 simultaneous texts for >=1.5s)
    let non_persistent: Vec<&ViewItem> = texts
        .iter()
        .copied()
        .filter(|it| {
            let shown: usize = view.readable_runs(it, None).iter().map(|r| r.length).sum();
            (shown as f64) < 0.5 * view.times.len() as f64
        })
        .collect();
    let frame_a = view.frame_area();
    let crowded_runs = runs(view.times.len(), |idx| {
        if view.times[idx] >= end_card {
            return false;
        }
        let has_footage = view.items.iter().any(|it| {
            it.kind == LayerType::Video
                && !it.is_mask
                && it.samples.opacity[idx] >= 0.5
                && area(box_at(it, idx)) >= 0.25 * frame_a
        });
        if !has_footage {
            return false;
        }
        let shown = non_persistent
            .iter()
            .filter(|&&it| view.readable_at(it, idx))
            .count();
        shown > 2
    });
    for run in crowded_runs {
        if (run.length as f64) < 1.5 * view.fps {
            continue;
        }
        findings.push(
            Finding::new(
                "text_load",
                Severity::Warn,
                format!(
                    "More than 2 texts compete over playing footage from {} s.",
                    sec(view.times[run.from])
                ),
            )
            .with_span(sec(view.times[run.from]), sec(view.times[run.to]))
            .with_measured(
                "3+ texts over footage",
                "at most 2 separate texts over footage",
            )
            .with_fix(FixSpec::hint(
                "Keep at most 2 text blocks over footage at once.",
            )),
        );
    }
    findings
}

/// The picture's rectangle inside a video layer's box.
fn picture_in(b: Rect, size: Option<&crate::types::MediaSize>) -> (f64, f64, f64, f64) {
    let w = b.width();
    let h = b.height();
    match size {
        Some(s) if s.width > 0.0 && s.height > 0.0 => {
            let scale = (w / s.width).min(h / s.height);
            (
                b.x0 + (w - s.width * scale) * 0.5,
                b.y0 + (h - s.height * scale) * 0.5,
                s.width * scale,
                s.height * scale,
            )
        }
        _ => (b.x0, b.y0, w, h),
    }
}

/// The frame read nearest `second` within `step`.
fn frame_near(
    frames: &[crate::types::BurnedWordFrame],
    second: f64,
    step: f64,
) -> Option<&crate::types::BurnedWordFrame> {
    if frames.is_empty() {
        return None;
    }
    let idx = frames.partition_point(|f| f.t < second);
    let mut best: Option<&crate::types::BurnedWordFrame> = None;
    for candidate in [
        idx.checked_sub(1).and_then(|i| frames.get(i)),
        frames.get(idx),
    ]
    .into_iter()
    .flatten()
    {
        if best.is_none_or(|b| (candidate.t - second).abs() < (b.t - second).abs()) {
            best = Some(candidate);
        }
    }
    best.filter(|f| (f.t - second).abs() <= step)
}

/// Half-cell-shifted place keys on the 25x40 grid.
fn place_keys(src: &str, across: f64, down: f64, tag: &str) -> [String; 4] {
    let one = |sx: f64, sy: f64| {
        format!(
            "p:{src}:{}:{}:{tag}",
            (across * 25.0 + sx + 0.5).floor() as i64,
            (down * 40.0 + sy + 0.5).floor() as i64
        )
    };
    [one(0.0, 0.0), one(0.0, 0.5), one(0.5, 0.0), one(0.5, 0.5)]
}

/// `word_load`: new words/sec over 5s and simultaneous words in one frame.
pub fn word_load(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    const LINE_FLOOR: f64 = 0.025;
    let (floor, _) = view.readable_floor();
    let line_floor = LINE_FLOOR * view.width.min(view.height);
    let texts: Vec<&ViewItem> = view
        .reading_texts()
        .into_iter()
        .filter(|i| i.role.as_deref() != Some("logo") && view.drawn_size(i) + 0.5 >= floor)
        .collect();
    let video_burned: Vec<(&ViewItem, &str, &crate::types::BurnedTextData)> = view
        .items
        .iter()
        .filter(|i| i.kind == LayerType::Video && !i.is_mask)
        .filter_map(|i| {
            let src = i.src.as_deref()?;
            let bt = ctx.burned_text.get(src)?;
            (!bt.word_frames.is_empty() || !bt.word_counts.is_empty()).then_some((i, src, bt))
        })
        .collect();
    if (texts.is_empty() && video_burned.is_empty()) || view.times.is_empty() {
        return Vec::new();
    }
    let step = (view.fps / 10.0).round().max(1.0) as usize;
    let mut captioned_samples = 0usize;
    let mut total_samples = 0usize;
    let mut seen: HashMap<String, f64> = HashMap::new();
    let mut fresh: Vec<(f64, usize, Option<String>)> = Vec::new();
    let mut busiest = (0usize, 0.0_f64, None::<String>);

    let mut idx = 0;
    while idx < view.times.len() {
        total_samples += 1;
        let t = view.times[idx];
        let mut frame_words = 0usize;
        let mut new_words = 0usize;
        let mut has_caption = false;
        let mut main_id: Option<String> = None;
        let mut frame_main_id: Option<String> = None;
        let mut now_keys: HashSet<String> = HashSet::new();

        for &item in &texts {
            if !view.readable_at(item, idx) || covered_at(view, item, idx) {
                continue;
            }
            let txt = item.text.as_deref().unwrap_or("");
            let wc = words_of(txt).len();
            if wc == 0 {
                continue;
            }
            frame_words += wc;
            if frame_main_id.is_none() {
                frame_main_id = Some(item.id.clone());
            }
            if item.role.as_deref() == Some("caption") {
                has_caption = true;
            }
            let key = format!("{}:{}", item.id, txt.trim().to_ascii_lowercase());
            let known = seen.get(&key).is_some_and(|&prev| prev >= t - 0.5 - 1e-6)
                || now_keys.contains(&key);
            now_keys.insert(key);
            if !known {
                new_words += wc;
                if main_id.is_none() {
                    main_id = Some(item.id.clone());
                }
            }
        }
        for &(item, src, bt) in &video_burned {
            if item.samples.opacity[idx] < 0.5
                || item.samples.blur[idx] > 2.0
                || covered_at(view, item, idx)
            {
                continue;
            }
            let Some(layer) = view.layer_of(&item.id) else {
                continue;
            };
            let source_t = kino_anim::media_frame_state(layer, t).source_time;
            if !bt.word_frames.is_empty() {
                let read_step = bt.step.max(0.25);
                let Some(frame) = frame_near(&bt.word_frames, source_t, read_step) else {
                    continue;
                };
                if frame.lines.is_empty() {
                    continue;
                }
                let pic = picture_in(box_at(item, idx), ctx.media_sizes.get(src));
                for line in &frame.lines {
                    if line.words == 0 {
                        continue;
                    }
                    let x = pic.0 + line.across * pic.2;
                    let y = pic.1 + line.down * pic.3;
                    if x < 0.0
                        || y < 0.0
                        || x > view.width
                        || y > view.height
                        || line.tall * pic.3 < line_floor
                    {
                        continue;
                    }
                    frame_words += line.words;
                    if frame_main_id.is_none() {
                        frame_main_id = Some(item.id.clone());
                    }
                    let mut keys = Vec::with_capacity(9);
                    if !line.key.is_empty() {
                        keys.push(format!("f:{}", line.key));
                    }
                    keys.extend(place_keys(
                        src,
                        line.across,
                        line.down,
                        &line.words.to_string(),
                    ));
                    if let Some(tick) = line.tick.as_deref().filter(|s| !s.is_empty()) {
                        keys.extend(place_keys(src, line.across, line.down, &format!("d{tick}")));
                    }
                    let known = keys.iter().any(|k| {
                        seen.get(k).is_some_and(|&prev| prev >= t - 0.5 - 1e-6)
                            || now_keys.contains(k)
                    });
                    for k in keys {
                        now_keys.insert(k);
                    }
                    if !known {
                        new_words += line.words;
                        if main_id.is_none() {
                            main_id = Some(item.id.clone());
                        }
                    }
                }
            } else {
                // Legacy fallback when only aggregate `(t, count)` word_counts are provided.
                let nearest = bt
                    .word_counts
                    .iter()
                    .min_by(|a, b| (a.0 - source_t).abs().total_cmp(&(b.0 - source_t).abs()))
                    .filter(|&&(rt, wc)| wc > 0 && (rt - source_t).abs() <= 0.5);
                let Some(&(_, wc)) = nearest else {
                    continue;
                };
                frame_words += wc;
                if frame_main_id.is_none() {
                    frame_main_id = Some(item.id.clone());
                }
                let key = format!("f:{}:{wc}", item.id);
                let known = seen.get(&key).is_some_and(|&prev| prev >= t - 0.5 - 1e-6)
                    || now_keys.contains(&key);
                now_keys.insert(key);
                if !known {
                    new_words += wc;
                    if main_id.is_none() {
                        main_id = Some(item.id.clone());
                    }
                }
            }
        }
        for key in now_keys {
            seen.insert(key, t);
        }
        if has_caption {
            captioned_samples += 1;
        }
        if frame_words > busiest.0 {
            busiest = (frame_words, t, frame_main_id.or_else(|| main_id.clone()));
        }
        fresh.push((t, new_words, main_id));
        idx += step;
    }

    let captions_led =
        total_samples > 0 && (captioned_samples as f64) >= 0.3 * total_samples as f64;
    let relaxed = view.video_type == Some(VideoType::Explainer) || captions_led;
    let (rate_budget, frame_budget) = if relaxed {
        (3.5, 24usize)
    } else {
        (2.0, 12usize)
    };
    let is_promo = match view.video_type {
        Some(VideoType::Promo | VideoType::Ad) => true,
        Some(_) => false,
        None => view.items.iter().any(|i| i.role.as_deref() == Some("logo")),
    };
    let severity = if is_promo {
        Severity::Warn
    } else {
        Severity::Info
    };
    let mut findings = Vec::new();

    // Sliding 5s window
    let mut best_sum = 0usize;
    let mut best_from = 0usize;
    let mut cur_sum = 0usize;
    let mut left = 0usize;
    for right in 0..fresh.len() {
        cur_sum += fresh[right].1;
        while fresh[right].0 - fresh[left].0 >= 5.0 - 1e-6 {
            cur_sum -= fresh[left].1;
            left += 1;
        }
        if cur_sum > best_sum {
            best_sum = cur_sum;
            best_from = left;
        }
    }
    let rate = best_sum as f64 / 5.0;
    if rate > rate_budget {
        let start = fresh[best_from].0;
        let mut f = Finding::new(
            "word_load",
            severity,
            format!(
                "Too much to read from {} s: {best_sum} new words in 5 s ({} a second, budget {rate_budget}).",
                sec(start),
                sec(rate)
            ),
        )
        .with_span(sec(start), sec((start + 5.0).min(view.duration)))
        .with_measured(format!("{} new words/s", sec(rate)), format!("at most {rate_budget} new words/s"))
        .with_fix(FixSpec::hint("Hold fewer words longer and cut lines the voice or picture already says."));
        if let Some(id) = &fresh[best_from].2 {
            f = f.with_item(id);
        }
        findings.push(f);
    }

    if busiest.0 > frame_budget {
        let mut f = Finding::new(
            "word_load",
            severity,
            format!(
                "{} words to read at once at {} s (budget {frame_budget}).",
                busiest.0,
                sec(busiest.1)
            ),
        )
        .with_time(sec(busiest.1))
        .with_measured(
            format!("{} words at once", busiest.0),
            format!("at most {frame_budget} words at once"),
        )
        .with_fix(FixSpec::hint(
            "Show one line at a time and trim redundant on-screen text.",
        ));
        if let Some(id) = busiest.2 {
            f = f.with_item(id);
        }
        findings.push(f);
    }
    findings
}

/// `placeholder_text`: visible text that is a stand-in ("lorem ipsum", "lyric line 1", "TBD", etc.).
pub fn placeholder_text(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut stands: Vec<(String, String, f64)> = Vec::new();
    for item in view.reading_texts() {
        let Some(first) = item.samples.opacity.iter().position(|&v| v > 0.05) else {
            continue;
        };
        for (text, _) in strings_of(item) {
            if !text.trim().is_empty() {
                stands.push((item.id.clone(), text, sec(view.times[first])));
            }
        }
    }
    let pairs: Vec<(String, String)> = stands
        .iter()
        .map(|(id, txt, _)| (id.clone(), txt.clone()))
        .collect();
    let found = placeholders_in(&pairs);
    if found.is_empty() {
        return Vec::new();
    }
    let first_id = &found[0].id;
    let first_at = stands
        .iter()
        .find(|(id, txt, _)| id == first_id && *txt == found[0].text)
        .map_or(0.0, |e| e.2);
    let names = found
        .iter()
        .take(6)
        .map(|m| {
            let n = view
                .item_by_id(&m.id)
                .map(|i| ctx.format_item_name(Some(&i.name)))
                .unwrap_or_else(|| format!("\"{}\"", m.id));
            format!("{n} \"{}\"", quote_text(&m.text))
        })
        .collect::<Vec<_>>()
        .join(", ");
    vec![Finding::new(
        "placeholder_text",
        Severity::Error,
        format!(
            "{} text{} a stand-in, not real words: {names}.",
            found.len(),
            if found.len() == 1 { " is" } else { "s are" }
        ),
    )
    .with_item(first_id)
    .with_span(first_at, sec(view.duration))
    .with_measured(
        format!("\"{}\" is {}", quote_text(&found[0].text), found[0].why),
        "real words from the brief, sources, or song",
    )
    .with_fix(FixSpec::hint(
        "Replace placeholder copy with real words using update_layer or add_captions {song, replace:\"placeholders\"}.",
    ))]
}
