//! Footage, camera, screen, subject, and clip-sync quality rules (20 rules).

use std::collections::{BTreeMap, HashSet};

use kino_anim::{
    effective_media_duration, media_frame_state, media_playback_range, media_sound_time,
};
use kino_audio_plan::sync::link_lag;
use kino_schema::{CueKind, Layer, LayerType};
use serde_json::json;

use crate::check_view::{CheckView, ViewItem, area, box_at, intersection, longest_run, runs, sec};
use crate::techniques::{covered_at, plate_changes, plates};
use crate::types::{CheckContext, Finding, FixSpec, Rect, SampleRun, Severity};

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn is_media(item: &ViewItem) -> bool {
    matches!(item.kind.as_str(), "image" | "video")
}

fn run_times(view: &CheckView, r: SampleRun) -> (f64, f64, f64) {
    let start = view.times.get(r.from).copied().unwrap_or(0.0);
    let end = view.times.get(r.to).copied().unwrap_or(start);
    let dur = (r.length as f64) / view.fps.max(1.0);
    (start, end, dur)
}

fn item_time_span(view: &CheckView, item: &ViewItem) -> (f64, f64) {
    let mut first = None;
    let mut last = None;
    for (i, &op) in item.samples.opacity.iter().enumerate() {
        if op >= 0.05 {
            if first.is_none() {
                first = Some(i);
            }
            last = Some(i);
        }
    }
    match (first, last) {
        (Some(f), Some(l)) => (view.times[f], view.times[l]),
        _ => (0.0, 0.0),
    }
}

fn layer_span(layer: &Layer, duration: f64) -> (f64, f64) {
    let start = layer.media_start.max(0.0);
    let end = if layer.media_duration > 0.0 {
        (start + layer.media_duration).min(duration)
    } else {
        duration
    };
    (start, end)
}

fn has_heavy_blur(view: &CheckView, item: &ViewItem, frame_idx: usize) -> bool {
    if item.samples.blur.get(frame_idx).copied().unwrap_or(0.0) >= 16.0 || item.blur >= 16.0 {
        return true;
    }
    let t = view.times.get(frame_idx).copied().unwrap_or(0.0);
    view.effects.iter().any(|ef| {
        ef.item_id == item.id
            && ef.effect == "blur"
            && t >= ef.start
            && t <= ef.end
            && ef
                .to
                .get("radius")
                .or_else(|| ef.from.get("radius"))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
                >= 16.0
    })
}

fn object_fit_of(layer: Option<&Layer>) -> &str {
    layer
        .and_then(|l| l.extra.get("objectFit"))
        .and_then(|v| v.as_str())
        .unwrap_or("cover")
}

/// The least of the frame a picture shows in to be judged by how it looks there.
const SHOWN_LEAST: f64 = 0.002;

/// Whether `item`'s picture is in the frame at sample `idx`: a cut-out's own figure where kino
/// knows its box, else the part of its box that nothing clips.
fn in_frame(view: &CheckView, item: &ViewItem, idx: usize) -> bool {
    let mut shown = view.visible_box_at(item, idx);
    if let Some(s) = item.samples.subject.as_ref() {
        let [x0, y0, x1, y1] = [&s.x0, &s.y0, &s.x1, &s.y1].map(|side| f64::from(side[idx]));
        shown = intersection(shown, Rect::new(x0, y0, x1, y1));
    }
    view.frame_share(shown) >= SHOWN_LEAST
}

/// Whether `item` is a part cut out of a clip that shows under it in the same place: the clip
/// frames it, and is told what is wrong with the picture they share.
fn on_its_clip(view: &CheckView, item: &ViewItem, idx: usize) -> bool {
    let Some(clip) = (item.cutout_of.as_deref()).and_then(|id| view.item_by_id(id)) else {
        return false;
    };
    let (part, whole) = (box_at(item, idx), box_at(clip, idx));
    [
        part.x0 - whole.x0,
        part.y0 - whole.y0,
        part.x1 - whole.x1,
        part.y1 - whole.y1,
    ]
    .iter()
    .all(|off| off.abs() < 2.0)
}

/// A size shown for less than this is over before anyone sees it is soft (s).
const SOFT_SEEN: f64 = 0.2;
/// Layers of one file a finding names after the worst; the rest are counted.
const SOFT_NAMED: usize = 8;

/// `soft_upscale`: image or video drawn at >2x output pixels per file pixel (error) or >1.3x
/// (warn), where it shows in the frame for long enough to see. A film too small for the frame is one
/// fact, so its layers are named together, the worst first, cut-outs of it among them.
pub fn check_soft_upscale(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if ctx.media_sizes.is_empty() {
        return Vec::new();
    }
    let mut films: BTreeMap<&str, Vec<(f64, usize, &ViewItem)>> = BTreeMap::new();
    for item in &view.items {
        // A clip with a cut-out of its own over it is judged, and the cut-out on it is that clip.
        let clip_of_a_part = !view.in_mask(item)
            && (view.items.iter()).any(|part| part.cutout_of.as_ref() == Some(&item.id));
        if !is_media(item) || (view.is_helper_layer(item) && !clip_of_a_part) {
            continue;
        }
        let Some(src) = item.src.as_deref() else {
            continue;
        };
        let Some(size) = ctx.media_sizes.get(src) else {
            continue;
        };
        if size.width <= 0.0 || size.height <= 0.0 {
            continue;
        }
        let fit = object_fit_of(view.layer_of(&item.id));
        let mut worst = 0.0_f64;
        let mut worst_idx = 0usize;
        // A flash cut, or what the camera flies past, is large for a moment nobody can study: only
        // a size it keeps for a while counts.
        let kept = (if item.in_room { 0.3 } else { SOFT_SEEN } * view.fps).round() as usize;
        let mut lately = std::collections::VecDeque::with_capacity(kept + 1);
        for (i, &op) in item.samples.opacity.iter().enumerate() {
            if op < 0.25 || has_heavy_blur(view, item, i) {
                lately.clear();
                continue;
            }
            let b = box_at(item, i);
            let bw = b.width();
            let bh = b.height();
            if bw <= 0.0 || bh <= 0.0 {
                continue;
            }
            let rx = bw / size.width;
            let ry = bh / size.height;
            let ratio = if fit == "contain" {
                rx.min(ry)
            } else {
                rx.max(ry)
            };
            lately.push_back(ratio);
            if lately.len() <= kept {
                continue;
            }
            let ratio = lately.iter().copied().fold(f64::MAX, f64::min);
            lately.pop_front();
            if ratio > worst.max(1.3)
                && in_frame(view, item, i)
                && !on_its_clip(view, item, i)
                && !covered_at(view, item, i)
            {
                worst = ratio;
                worst_idx = i;
            }
        }
        if worst > 1.3 {
            let film = ctx.cutouts.get(src).map_or(src, String::as_str);
            films
                .entry(film)
                .or_default()
                .push((worst, worst_idx, item));
        }
    }

    films
        .into_values()
        .map(|mut shots| {
            shots.sort_by(|a, b| b.0.total_cmp(&a.0));
            let layers: Vec<String> = shots.iter().map(|shot| shot.2.id.clone()).collect();
            let at = |idx: usize| view.times.get(idx).copied().unwrap_or(0.0);
            let (ratio, idx, item) = shots[0];
            let rest = &shots[1..];
            let mut more = match rest.len() {
                0 => String::new(),
                1 => ", and 1 more layer of that file is over 1.3x: ".to_string(),
                n => format!(", and {n} more layers of that file are over 1.3x: "),
            };
            let named: Vec<String> = (rest.iter().take(SOFT_NAMED))
                .map(|(ratio, idx, item)| {
                    let name = ctx.format_item_name(Some(&item.name));
                    format!("{name} {ratio:.2}x at {:.2}s", at(*idx))
                })
                .collect();
            more.push_str(&named.join(", "));
            if rest.len() > SOFT_NAMED {
                more.push_str(&format!(", +{}", rest.len() - SOFT_NAMED));
            }
            let sev = if ratio > 2.0 {
                Severity::Error
            } else {
                Severity::Warn
            };
            let t = at(idx);
            let finding = Finding::new(
                "soft_upscale",
                sev,
                format!(
                    "{} is upscaled to {:.2}x its source pixels at {:.2}s{more}.",
                    ctx.format_item_name(Some(&item.name)),
                    ratio,
                    t
                ),
            )
            .with_item(item.id.clone())
            .with_time(t)
            .with_measured(format!("{:.2}x", ratio), "<= 1.3x (gate 2.0x)")
            .with_fix(FixSpec::hint(
                "Use a higher-resolution source or shrink the layer to stay near 1.0x.",
            ));
            if layers.len() > 1 {
                finding.with_items(layers)
            } else {
                finding
            }
        })
        .collect()
}

/// `frozen_footage`: video clip filling >=30% of the frame stopped/held for >=0.3s.
pub fn check_frozen_footage(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    const FREEZE_MIN: f64 = 0.3;
    const FREEZE_WINDOW: f64 = 0.25;
    const FREEZE_SPEED: f64 = 0.2;
    const FREEZE_AREA: f64 = 0.3;
    const CUE_WINDOW: f64 = 0.2;

    let mut out = Vec::new();
    let back = (FREEZE_WINDOW * view.fps).round().max(1.0) as usize;
    let on_screen = |item: &ViewItem, idx: usize| -> bool {
        item.samples.opacity[idx] >= 0.5 && !covered_at(view, item, idx)
    };
    let watched = |item: &ViewItem, idx: usize| -> bool {
        on_screen(item, idx) && view.frame_share(box_at(item, idx)) >= FREEZE_AREA
    };

    let hit_times: Vec<f64> = view
        .cues
        .iter()
        .filter(|c| matches!(c.kind, CueKind::Accent | CueKind::Beat | CueKind::Marker))
        .map(|c| c.time)
        .collect();

    for item in &view.items {
        if item.kind != "video" || view.is_helper_layer(item) {
            continue;
        }
        let Some(layer) = view.layer_of(&item.id) else {
            continue;
        };
        let source_times: Vec<f64> = view
            .times
            .iter()
            .map(|&t| media_frame_state(layer, t).source_time)
            .collect();
        // How much of the file went by, back or forth: frames that step to and fro (lip sync) move.
        let stopped = |idx: usize| -> bool {
            let before = idx.saturating_sub(back);
            let passed = view.times[idx] - view.times[before];
            let moved: f64 = source_times[before..=idx]
                .windows(2)
                .map(|pair| (pair[1] - pair[0]).abs())
                .sum();
            passed > 0.0 && moved < FREEZE_SPEED * passed
        };

        let mut start_opt: Option<usize> = None;
        let mut long_runs: Vec<(usize, usize)> = Vec::new();
        for idx in 0..=view.times.len() {
            if idx < view.times.len() && watched(item, idx) && stopped(idx) {
                if start_opt.is_none() {
                    start_opt = Some(idx);
                }
                continue;
            }
            if let Some(st) = start_opt.take()
                && view.times[idx - 1] - view.times[st] + 1.0 / view.fps >= FREEZE_MIN
            {
                long_runs.push((st, idx - 1));
            }
        }

        for (from, to) in long_runs {
            let start_idx = from.saturating_sub(back);
            let start_t = view.times[start_idx];
            let end_t = view.times[to] + 1.0 / view.fps;
            // Skip planned freeze-frame moves
            let planned = view.moves.iter().any(|m| {
                m.tags.iter().any(|t| t == "freeze-frame")
                    && layer
                        .animations
                        .iter()
                        .any(|a| a.id().starts_with(&format!("{}.", m.id)))
                    && start_t >= m.start - FREEZE_WINDOW - 0.05
                    && view.times[to] <= m.end + 0.05
            });
            if planned {
                continue;
            }
            let mut cut_in_idx = from;
            while cut_in_idx > 0 && on_screen(item, cut_in_idx - 1) {
                cut_in_idx -= 1;
            }
            let on_cut = start_t - view.times[cut_in_idx] <= CUE_WINDOW;
            let on_cue = !on_cut
                && hit_times
                    .iter()
                    .any(|&ht| (ht - start_t).abs() <= CUE_WINDOW);
            let play_end = layer.media_start + effective_media_duration(layer);
            let held_after = play_end.is_finite()
                && !media_frame_state(layer, view.times[from]).playing
                && view.times[from] >= play_end - 1e-6;
            let sev = if on_cue {
                Severity::Warn
            } else {
                Severity::Error
            };
            out.push(
                Finding::new(
                    "frozen_footage",
                    sev,
                    format!(
                        "{} shows frozen video for {}s starting at {}s{}.",
                        ctx.format_item_name(Some(&item.name)),
                        sec(end_t - start_t),
                        sec(start_t),
                        if held_after { " (held past play end)" } else { "" }
                    ),
                )
                .with_item(item.id.clone())
                .with_span(sec(start_t), sec(end_t))
                .with_measured(format!("{}s", sec(end_t - start_t)), "< 0.30s")
                .with_fix(FixSpec::hint(
                    "Trim the layer to the clip's moving playback range or waive a deliberate freeze.",
                )),
            );
        }
    }
    out
}

/// How much more of the picture a crop loses than filling the frame from its shape needs: a wide
/// film over a 16:9 frame always loses its ends, and that is no framing mistake.
fn crop_beyond_fill(view: &CheckView, drawn: Rect, file_aspect: f64) -> f64 {
    let lost = |from: f64, to: f64, end: f64| {
        1.0 - (to.min(end) - from.max(0.0)).max(0.0) / (to - from).max(1.0)
    };
    let frame_aspect = view.width / view.height;
    let across = lost(drawn.x0, drawn.x1, view.width) - (1.0 - frame_aspect / file_aspect).max(0.0);
    let down = lost(drawn.y0, drawn.y1, view.height) - (1.0 - file_aspect / frame_aspect).max(0.0);
    across.max(down)
}

/// The whole picture as a box draws it: a cover fit spreads past the box's own edges.
fn drawn_picture(b: Rect, fit: &str, file_aspect: f64) -> Rect {
    let (mut half_w, mut half_h) = (b.width() / 2.0, b.height() / 2.0);
    if fit != "contain" && fit != "fill" {
        (half_w, half_h) = (
            half_w.max(half_h * file_aspect),
            half_h.max(half_w / file_aspect),
        );
    }
    let (cx, cy) = ((b.x0 + b.x1) / 2.0, (b.y0 + b.y1) / 2.0);
    Rect::new(cx - half_w, cy - half_h, cx + half_w, cy + half_h)
}

/// A subject box counts this many seconds of the file around the frame it was marked on.
const MARK_HOLDS: f64 = 0.25;

/// The boxes `mark_subject` keeps for the file a layer plays: file time, then left, top, width and
/// height in % of the picture.
fn marks_of(layer: Option<&Layer>) -> Vec<(f64, [f64; 4])> {
    let set = layer.and_then(|layer| Some((layer, layer.extra.get("subjectBoxes")?)));
    let Some((_, set)) = set.filter(|(layer, set)| set["src"].as_str() == Some(&layer.src)) else {
        return Vec::new();
    };
    let read = |entry: &serde_json::Value| {
        let [x, y, w, h] = [0, 1, 2, 3].map(|side| entry["box"][side].as_f64());
        Some((entry["at"].as_f64()?, [x?, y?, w?, h?]))
    };
    (set["boxes"].as_array().into_iter().flatten())
        .filter_map(read)
        .collect()
}

/// Where the frame cuts off a subject marked with `mark_subject`. One that fills half the frame or
/// more is a close-up.
fn marks_cut_off(
    view: &CheckView,
    item: &ViewItem,
    marks: &[(f64, [f64; 4])],
    file_aspect: f64,
) -> Vec<SampleRun> {
    let Some(layer) = view.layer_of(&item.id).filter(|_| !marks.is_empty()) else {
        return Vec::new();
    };
    runs(view.times.len(), |i| {
        if item.samples.opacity[i] < 0.5 {
            return false;
        }
        let at = media_frame_state(layer, view.times[i]).source_time;
        let mark = (marks.iter())
            .filter(|mark| (mark.0 - at).abs() <= MARK_HOLDS)
            .min_by(|a, b| (a.0 - at).abs().total_cmp(&(b.0 - at).abs()));
        let Some((_, [x, y, w, h])) = mark else {
            return false;
        };
        let whole = drawn_picture(box_at(item, i), object_fit_of(Some(layer)), file_aspect);
        let (left, top) = (
            whole.x0 + whole.width() * x / 100.0,
            whole.y0 + whole.height() * y / 100.0,
        );
        let subject = Rect::new(
            left,
            top,
            left + whole.width() * w / 100.0,
            top + whole.height() * h / 100.0,
        );
        view.inside_share(subject) < 0.85 && view.frame_share(subject) < 0.5
    })
}

/// `crop_no_subject`: a crop of full-frame footage that cuts off its marked subject or a face it
/// shows, or that cuts closer than filling the frame needs with no subject marked.
pub fn check_crop_no_subject(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for item in &view.items {
        if !is_media(item) || view.is_helper_layer(item) {
            continue;
        }
        let Some(src) = item.src.as_deref() else {
            continue;
        };
        let Some(size) = ctx.media_sizes.get(src) else {
            continue;
        };
        if size.width <= 0.0 || size.height <= 0.0 {
            continue;
        }
        let fit = object_fit_of(view.layer_of(&item.id));
        let mut cropped_idx = None;
        let mut closer_idx = None;
        for i in 0..view.times.len() {
            if item.samples.opacity[i] < 0.5 || !view.covers_frame(item) {
                continue;
            }
            let b = box_at(item, i);
            let bw = b.width().max(1.0);
            let bh = b.height().max(1.0);
            let cut_left = (-b.x0).max(0.0) / bw;
            let cut_right = (b.x1 - view.width).max(0.0) / bw;
            let cut_top = (-b.y0).max(0.0) / bh;
            let cut_bottom = (b.y1 - view.height).max(0.0) / bh;
            let file_aspect = size.width / size.height;
            let box_aspect = bw / bh;
            let cover_crop = if fit != "contain" {
                1.0 - (file_aspect / box_aspect).min(box_aspect / file_aspect)
            } else {
                0.0
            };
            if cut_left > 0.08
                || cut_right > 0.08
                || cut_top > 0.08
                || cut_bottom > 0.08
                || cover_crop > 0.16
            {
                cropped_idx = cropped_idx.or(Some(i));
                if crop_beyond_fill(view, drawn_picture(b, fit, file_aspect), file_aspect) > 0.08 {
                    closer_idx = Some(i);
                    break;
                }
            }
        }
        let Some(idx) = cropped_idx else {
            continue;
        };
        // Moved alone, a part that lies on its clip would leave its place in the picture.
        if on_its_clip(view, item, idx) {
            continue;
        }
        let t = view.times[idx];
        let marks = marks_of(view.layer_of(&item.id));
        let has_mark =
            item.subject_box.is_some() || item.samples.subject.is_some() || !marks.is_empty();

        let figure = item.samples.subject.as_ref();
        if figure.is_some() || !marks.is_empty() {
            let clipped_runs = figure.map(|subj| {
                runs(view.times.len(), |i| {
                    if item.samples.opacity[i] < 0.5 {
                        return false;
                    }
                    let sb = Rect::new(
                        subj.x0[i] as f64,
                        subj.y0[i] as f64,
                        subj.x1[i] as f64,
                        subj.y1[i] as f64,
                    );
                    sb.area() > 0.0 && view.inside_share(sb) < 0.85
                })
            });
            // A cut-out's box is measured on every frame; a mark was put on one by eye.
            let severity = match figure {
                Some(_) => Severity::Error,
                None => Severity::Warn,
            };
            let clipped_runs = clipped_runs
                .unwrap_or_else(|| marks_cut_off(view, item, &marks, size.width / size.height));
            if let Some(r) = longest_run(&clipped_runs) {
                let (start, end, dur) = run_times(view, r);
                if dur >= 0.2 {
                    out.push(
                        Finding::new(
                            "crop_no_subject",
                            severity,
                            format!(
                                "{} cuts off its marked subject (under 85% inside frame) at {:.2}s.",
                                ctx.format_item_name(Some(&item.name)),
                                start
                            ),
                        )
                        .with_item(item.id.clone())
                        .with_span(start, end)
                        .with_fix(FixSpec::FrameShot {
                            item_id: item.id.clone(),
                            text: "Reframe the clip so the marked subject stays inside the frame."
                                .to_string(),
                            auto: true,
                        }),
                    );
                    continue;
                }
            }
        }

        if let Some(people) = ctx.people.get(src) {
            let b = box_at(item, idx);
            let mut face_clipped = false;
            for sample in &people.samples {
                for face in &sample.faces {
                    let frect = Rect::new(
                        b.x0 + face[0] * b.width(),
                        b.y0 + face[1] * b.height(),
                        b.x0 + (face[0] + face[2]) * b.width(),
                        b.y0 + (face[1] + face[3]) * b.height(),
                    );
                    if view.inside_share(frect) < 0.85 {
                        face_clipped = true;
                        break;
                    }
                }
            }
            if face_clipped {
                out.push(
                    Finding::new(
                        "crop_no_subject",
                        if has_mark {
                            Severity::Warn
                        } else {
                            Severity::Error
                        },
                        format!(
                            "{} crops a detected face outside the frame at {:.2}s.",
                            ctx.format_item_name(Some(&item.name)),
                            t
                        ),
                    )
                    .with_item(item.id.clone())
                    .with_time(t)
                    .with_fix(FixSpec::FrameShot {
                        item_id: item.id.clone(),
                        text: "Adjust crop or pan to keep the face inside the frame.".to_string(),
                        auto: true,
                    }),
                );
                continue;
            }
        }

        if let Some(idx) = closer_idx.filter(|_| !has_mark) {
            out.push(
                Finding::new(
                    "crop_no_subject",
                    Severity::Warn,
                    format!(
                        "{} crops off more than 8% of the source beyond filling the frame, with no subject marked.",
                        ctx.format_item_name(Some(&item.name))
                    ),
                )
                .with_item(item.id.clone())
                .with_time(view.times[idx])
                .with_fix(FixSpec::hint(
                    "Mark the subject with mark_subject so kino can verify framing.",
                )),
            );
        }
    }
    out
}

/// `source_cut`: info fact when a video layer spans an internal cut in its source file. A clip that
/// is off, or in a group that is, shows no picture of its own.
pub fn check_source_cut(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if ctx.source_shots.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for item in &view.items {
        if item.kind != "video" {
            continue;
        }
        let Some(src) = item.src.as_deref() else {
            continue;
        };
        let Some(shots) = ctx.source_shots.get(src) else {
            continue;
        };
        let off = |up: &&ViewItem| view.layer_of(&up.id).is_some_and(|layer| !layer.visible);
        if view.chain_of(item).iter().any(off) {
            continue;
        }
        let Some(layer) = view.layer_of(&item.id) else {
            continue;
        };
        let Some(range) = media_playback_range(layer, view.duration) else {
            continue;
        };
        let r_start = range.offset;
        let r_end = range.offset + range.duration;
        let (item_start, _) = item_time_span(view, item);
        for shot in shots {
            if shot.start > r_start + 0.08 && shot.start < r_end - 0.08 {
                let scene_t = item_start + (shot.start - r_start);
                out.push(
                    Finding::new(
                        "source_cut",
                        Severity::Info,
                        format!(
                            "{} crosses a source cut at file {:.2}s (scene {:.2}s).",
                            ctx.format_item_name(Some(&item.name)),
                            shot.start,
                            scene_t
                        ),
                    )
                    .with_item(item.id.clone())
                    .with_time(scene_t)
                    .with_fix(FixSpec::hint(
                        "Trim the layer to stay inside one source shot.",
                    )),
                );
                break;
            }
        }
    }
    out
}

/// `damaged_clip`: a clip on screen never shows a part of its file whose picture is damaged
/// (`ctx.media_damage`, measured when the file was imported). One finding a layer: the first
/// stretch of the scene that shows a damaged part.
pub fn check_damaged_clip(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if ctx.media_damage.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for item in &view.items {
        if item.kind != "video" {
            continue;
        }
        let Some(damage) = item
            .src
            .as_deref()
            .and_then(|src| ctx.media_damage.get(src))
        else {
            continue;
        };
        let Some(layer) = view.layer_of(&item.id) else {
            continue;
        };
        let spans = damage.damaged_spans();
        let source_at = |idx: usize| media_frame_state(layer, view.times[idx]).source_time;
        let shown = |idx: usize| {
            let at = source_at(idx);
            item.samples.opacity[idx] >= 0.5
                && !covered_at(view, item, idx)
                && spans.iter().any(|&(start, end)| at >= start && at < end)
        };
        let Some(from) = (0..view.times.len()).find(|&idx| shown(idx)) else {
            continue;
        };
        let mut to = from;
        while to + 1 < view.times.len() && shown(to + 1) {
            to += 1;
        }
        let start = sec(view.times[from]);
        let end = sec(view.duration.min(view.times[to] + 1.0 / view.fps));
        let file = format!("file {}-{} s", sec(source_at(from)), sec(source_at(to)));
        out.push(
            Finding::new(
                "damaged_clip",
                Severity::Warn,
                format!(
                    "{} shows a damaged part of its file from {start} to {end} s ({file}): the file has {}.",
                    ctx.format_item_name(Some(&item.name)),
                    damage.text()
                ),
            )
            .with_item(item.id.clone())
            .with_span(start, end)
            .with_measured(
                format!("{file} on screen"),
                "a clip plays only the clean parts of its file",
            )
            .with_fix(FixSpec::hint(
                "Look at those file seconds (look {mode:\"source\", layer}). Play a clean part instead (mediaOffset, mediaDuration), or ask the person for a clean copy of the file and replace it (replace_media).",
            )),
        );
    }
    out
}

/// `burned_in_mark`: clip shows a burned-in logo or watermark for >=0.3s.
pub fn check_burned_in_mark(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if ctx.burned_text.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for item in &view.items {
        if !is_media(item) {
            continue;
        }
        let Some(src) = item.src.as_deref() else {
            continue;
        };
        let Some(bt) = ctx.burned_text.get(src) else {
            continue;
        };
        if bt.marks.is_empty() {
            continue;
        }
        for mark in &bt.marks {
            let run_list = runs(view.times.len(), |i| {
                if item.samples.opacity[i] < 0.4 || covered_at(view, item, i) {
                    return false;
                }
                let b = box_at(item, i);
                let mr = Rect::new(
                    b.x0 + mark[0] * b.width(),
                    b.y0 + mark[1] * b.height(),
                    b.x0 + (mark[0] + mark[2]) * b.width(),
                    b.y0 + (mark[1] + mark[3]) * b.height(),
                );
                view.inside_share(mr) > 0.3
            });
            if let Some(r) = longest_run(&run_list) {
                let (start, end, dur) = run_times(view, r);
                if dur >= 0.3 {
                    out.push(
                        Finding::new(
                            "burned_in_mark",
                            Severity::Warn,
                            format!(
                                "{} shows a burned-in watermark/logo for {:.2}s.",
                                ctx.format_item_name(Some(&item.name)),
                                dur
                            ),
                        )
                        .with_item(item.id.clone())
                        .with_span(start, end)
                        .with_fix(FixSpec::hint(
                            "Crop out the watermark, cover it, or pick a clean clip.",
                        )),
                    );
                    break;
                }
            }
        }
    }
    out
}

/// `burned_subtitles`: clip shows its own burned-in subtitles for >=0.2s.
pub fn check_burned_subtitles(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if ctx.burned_text.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for item in &view.items {
        if !is_media(item) {
            continue;
        }
        let Some(src) = item.src.as_deref() else {
            continue;
        };
        let Some(bt) = ctx.burned_text.get(src) else {
            continue;
        };
        let Some(layer) = view.layer_of(&item.id) else {
            continue;
        };
        for span in &bt.subtitle_ranges {
            let run_list = runs(view.times.len(), |i| {
                if item.samples.opacity[i] < 0.4 || covered_at(view, item, i) {
                    return false;
                }
                let mt = media_sound_time(layer, view.times[i]);
                mt >= span[0] && mt <= span[1]
            });
            if let Some(r) = longest_run(&run_list) {
                let (start, end, dur) = run_times(view, r);
                if dur >= 0.2 {
                    out.push(
                        Finding::new(
                            "burned_subtitles",
                            Severity::Warn,
                            format!(
                                "{} displays burned-in subtitles from {:.2}s to {:.2}s.",
                                ctx.format_item_name(Some(&item.name)),
                                start,
                                end
                            ),
                        )
                        .with_item(item.id.clone())
                        .with_span(start, end)
                        .with_fix(FixSpec::hint(
                            "Crop the subtitle band, trim to a clean stretch, or swap footage.",
                        )),
                    );
                    break;
                }
            }
        }
    }
    out
}

/// `burned_text`: info fact when kino text appears alongside burned-in footage text.
pub fn check_burned_text(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if ctx.burned_text.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let texts: Vec<&ViewItem> = view.items.iter().filter(|i| i.kind == "text").collect();
    for item in &view.items {
        if !is_media(item) {
            continue;
        }
        let Some(src) = item.src.as_deref() else {
            continue;
        };
        let Some(bt) = ctx.burned_text.get(src) else {
            continue;
        };
        if bt.subtitle_ranges.is_empty() && bt.marks.is_empty() {
            continue;
        }
        let layer = view.layer_of(&item.id);
        let run_list = runs(view.times.len(), |i| {
            if item.samples.opacity[i] < 0.4
                || covered_at(view, item, i)
                || !texts.iter().any(|tx| tx.samples.opacity[i] >= 0.4)
            {
                return false;
            }
            let b = box_at(item, i);
            let mark_shown = bt.marks.iter().any(|mark| {
                let mr = Rect::new(
                    b.x0 + mark[0] * b.width(),
                    b.y0 + mark[1] * b.height(),
                    b.x0 + (mark[0] + mark[2]) * b.width(),
                    b.y0 + (mark[1] + mark[3]) * b.height(),
                );
                view.inside_share(mr) > 0.3
            });
            let sub_shown = layer.is_some_and(|l| {
                let mt = media_sound_time(l, view.times[i]);
                bt.subtitle_ranges
                    .iter()
                    .any(|span| mt >= span[0] && mt <= span[1])
            });
            mark_shown || sub_shown
        });
        if let Some(r) = longest_run(&run_list) {
            let (start, end, dur) = run_times(view, r);
            if dur >= 0.3 {
                out.push(
                    Finding::new(
                        "burned_text",
                        Severity::Info,
                        format!(
                            "Text appears over burned-in text in {} from {:.2}s to {:.2}s.",
                            ctx.format_item_name(Some(&item.name)),
                            start,
                            end
                        ),
                    )
                    .with_item(item.id.clone())
                    .with_span(start, end),
                );
            }
        }
    }
    out
}

/// `narrow_window`: full-frame footage keeps <40% of its file width for >=0.2s (no face/saliency).
pub fn check_narrow_window(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if ctx.media_sizes.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for item in &view.items {
        if !is_media(item) || view.is_helper_layer(item) || !view.covers_frame(item) {
            continue;
        }
        let Some(src) = item.src.as_deref() else {
            continue;
        };
        let Some(size) = ctx.media_sizes.get(src) else {
            continue;
        };
        if size.is_screenshot || size.width <= 0.0 || size.height <= 0.0 {
            continue;
        }
        if let Some(people) = ctx.people.get(src)
            && people
                .samples
                .iter()
                .any(|s| !s.faces.is_empty() || !s.saliency.is_empty())
        {
            continue;
        }
        let fit = object_fit_of(view.layer_of(&item.id));
        let run_list = runs(view.times.len(), |i| {
            if item.samples.opacity[i] < 0.5 {
                return false;
            }
            let b = box_at(item, i);
            let visible_w = b.x1.min(view.width) - b.x0.max(0.0);
            let file_drawn_w = if fit != "contain" {
                b.width().max(b.height() * (size.width / size.height))
            } else {
                b.width()
            };
            file_drawn_w > 0.0 && (visible_w / file_drawn_w) < 0.40
        });
        if let Some(r) = longest_run(&run_list) {
            let (start, end, dur) = run_times(view, r);
            if dur >= 0.2 {
                out.push(
                    Finding::new(
                        "narrow_window",
                        Severity::Warn,
                        format!(
                            "{} shows less than 40% of its source width for {:.2}s.",
                            ctx.format_item_name(Some(&item.name)),
                            dur
                        ),
                    )
                    .with_item(item.id.clone())
                    .with_span(start, end)
                    .with_fix(FixSpec::hint(
                        "Use footage matching the video aspect ratio or mark a clear subject.",
                    )),
                );
            }
        }
    }
    out
}

/// `clip_reuse`: in >=15s video with 4+ full-frame files, same file moment fills frame 4+ times, repeats >35%, or one file >60% while another is unused.
pub fn check_clip_reuse(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if view.duration < 15.0 {
        return Vec::new();
    }
    let videos: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|i| i.kind == "video" && i.src.is_some() && !i.is_mask)
        .collect();
    if videos.is_empty() {
        return Vec::new();
    }
    let shown: Vec<Option<&ViewItem>> = (0..view.times.len())
        .map(|idx| {
            let mut best: Option<&ViewItem> = None;
            for &it in &videos {
                if it.samples.opacity[idx] < 0.5 || covered_at(view, it, idx) {
                    continue;
                }
                if view.frame_share(view.visible_box_at(it, idx)) < 0.9 {
                    continue;
                }
                if best.is_none_or(|b| it.z > b.z) {
                    best = Some(it);
                }
            }
            best
        })
        .collect();

    struct Shot<'a> {
        item: &'a ViewItem,
        first: usize,
        last: usize,
        samples: usize,
        range: Option<(f64, f64)>,
    }
    struct FileEntry<'a> {
        samples: usize,
        shots: Vec<Shot<'a>>,
    }

    let gap = (0.25 * view.fps).round() as usize;
    let step = 1.0 / view.fps;
    let mut files: BTreeMap<&str, FileEntry<'_>> = BTreeMap::new();
    for (idx, item_opt) in shown.iter().enumerate() {
        let Some(item) = item_opt else {
            continue;
        };
        let src = item.src.as_deref().unwrap();
        let entry = files.entry(src).or_insert_with(|| FileEntry {
            samples: 0,
            shots: Vec::new(),
        });
        entry.samples += 1;
        if let Some(last) = entry.shots.last_mut()
            && last.item.id == item.id
            && idx <= last.last + gap + 1
        {
            last.last = idx;
            last.samples += 1;
        } else {
            entry.shots.push(Shot {
                item,
                first: idx,
                last: idx,
                samples: 1,
                range: None,
            });
        }
    }

    let same_moment = |one: (f64, f64), two: (f64, f64)| -> bool {
        let ov = one.1.min(two.1) - one.0.max(two.0);
        ov >= 0.5 * (one.1 - one.0).min(two.1 - two.0) || (one.0 - two.0).abs() <= 1.0
    };

    let used_srcs: HashSet<&str> = files.keys().copied().collect();
    let unused_srcs: Vec<&str> = ctx
        .media_sizes
        .keys()
        .map(String::as_str)
        .filter(|k| !used_srcs.contains(k))
        .collect();
    let num_files = files.len();
    let mut out = Vec::new();

    for (src, mut entry) in files {
        let share = entry.samples as f64 / shown.len().max(1) as f64;
        for shot in &mut entry.shots {
            if let Some(layer) = view.layer_of(&shot.item.id) {
                let a = media_sound_time(layer, view.times[shot.first]);
                let b = media_sound_time(layer, view.times[shot.last] + step);
                shot.range = Some((a.min(b), a.max(b)));
            }
        }
        let mut groups: Vec<Vec<usize>> = Vec::new();
        for (si, shot) in entry.shots.iter().enumerate() {
            let Some(sr) = shot.range else {
                continue;
            };
            if let Some(g) = groups.iter_mut().find(|g| {
                g.iter()
                    .any(|&mi| entry.shots[mi].range.is_some_and(|mr| same_moment(mr, sr)))
            }) {
                g.push(si);
            } else {
                groups.push(vec![si]);
            }
        }
        let again: Vec<&Vec<usize>> = groups.iter().filter(|g| g.len() > 1).collect();
        let most = again.iter().copied().max_by_key(|g| g.len());
        let repeated = again
            .iter()
            .flat_map(|g| g.iter().skip(1))
            .map(|&si| entry.shots[si].samples)
            .sum::<usize>() as f64
            / shown.len().max(1) as f64;

        if num_files >= 4
            && let Some(m) = most
            && (m.len() >= 4 || repeated > 0.35)
        {
            let first_shot = &entry.shots[m[0]];
            out.push(
                Finding::new(
                    "clip_reuse",
                    Severity::Warn,
                    format!(
                        "The same moment of \"{}\" fills the frame {} times ({:.0}% repeats).",
                        src,
                        m.len(),
                        repeated * 100.0
                    ),
                )
                .with_item(first_shot.item.id.clone())
                .with_time(sec(view.times[first_shot.first]))
                .with_measured(format!("{}x", m.len()), "< 4x")
                .with_fix(FixSpec::hint("Vary the mediaOffset or use another clip.")),
            );
        } else if share > 0.60 && !unused_srcs.is_empty() && !entry.shots.is_empty() {
            let first_shot = &entry.shots[0];
            out.push(
                Finding::new(
                    "clip_reuse",
                    Severity::Warn,
                    format!(
                        "\"{}\" takes {:.0}% of the video while other imported clips are unused.",
                        src,
                        share * 100.0
                    ),
                )
                .with_item(first_shot.item.id.clone())
                .with_time(sec(view.times[first_shot.first]))
                .with_measured(format!("{:.0}%", share * 100.0), "<= 60%")
                .with_fix(FixSpec::hint(
                    "Bring in the unused imported footage for variety.",
                )),
            );
        }
    }
    out
}

/// `jump_cut`: back-to-back full-frame shots from the same video file framed alike with no join.
pub fn check_jump_cut(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut shots: Vec<(&ViewItem, usize, usize)> = Vec::new();
    for item in &view.items {
        if item.kind != "video"
            || item.src.is_none()
            || view.is_helper_layer(item)
            || !view.covers_frame(item)
        {
            continue;
        }
        let mut first = None;
        let mut last = None;
        for (i, &op) in item.samples.opacity.iter().enumerate() {
            if op >= 0.85 {
                if first.is_none() {
                    first = Some(i);
                }
                last = Some(i);
            }
        }
        if let (Some(f), Some(l)) = (first, last) {
            shots.push((item, f, l));
        }
    }
    shots.sort_by_key(|&(_, f, _)| f);

    let mut out = Vec::new();
    for w in shots.windows(2) {
        let (a, _af, al) = w[0];
        let (b, bf, _bl) = w[1];
        if a.src != b.src {
            continue;
        }
        let ta = view.times[al];
        let tb = view.times[bf];
        if (tb - ta).abs() > 0.15 {
            continue;
        }
        let (Some(alayer), Some(blayer)) = (view.layer_of(&a.id), view.layer_of(&b.id)) else {
            continue;
        };
        let ma = media_sound_time(alayer, ta);
        let mb = media_sound_time(blayer, tb);
        if (mb - ma) < 0.1 {
            continue;
        }
        // Two different shots of one file are an ordinary cut.
        let other_shot = (a.src.as_ref().and_then(|src| ctx.source_shots.get(src)))
            .is_some_and(|shots| shots.iter().any(|s| s.start > ma && s.start <= mb));
        if other_shot {
            continue;
        }
        let ba = box_at(a, al);
        let bb = box_at(b, bf);
        let size_diff = ((bb.width() - ba.width()).abs() / ba.width().max(1.0))
            .max((bb.height() - ba.height()).abs() / ba.height().max(1.0));
        let place_diff =
            ((bb.x0 - ba.x0).abs() / view.width).max((bb.y0 - ba.y0).abs() / view.height);
        if size_diff > 0.10 || place_diff > 0.05 {
            continue;
        }
        let joined = view.tweens.iter().any(|tw| {
            (tw.item_id == a.id || tw.item_id == b.id)
                && tw.start <= tb + 0.1
                && tw.end >= ta - 0.1
                && tw
                    .keys
                    .iter()
                    .any(|k| matches!(k.as_str(), "opacity" | "x" | "y" | "scaleX" | "scaleY"))
        }) || view.effects.iter().any(|ef| {
            (ef.item_id == a.id || ef.item_id == b.id)
                && ef.effect == "blur"
                && ef.start <= tb + 0.1
                && ef.end >= ta - 0.1
        });
        if joined {
            continue;
        }
        out.push(
            Finding::new(
                "jump_cut",
                Severity::Warn,
                format!(
                    "Jump cut between {} and {} at {:.2}s (same file, same framing).",
                    ctx.format_item_name(Some(&a.name)),
                    ctx.format_item_name(Some(&b.name)),
                    tb
                ),
            )
            .with_item(b.id.clone())
            .with_other(a.id.clone())
            .with_time(tb)
            .with_fix(FixSpec::hint(
                "Insert a cutaway, punch in by >10%, or join with a transition.",
            )),
        );
    }
    out
}

/// `track_lost`: pinned layer follows a track through <0.5 confidence for >0.3s.
pub fn check_track_lost(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for layer in &view.scene.layers {
        let Some(pin) = layer.pin.as_ref() else {
            continue;
        };
        if pin.path.is_empty() {
            continue;
        }
        // LayerPin.path rows: [t, x, y, scale, rotation, confidence]
        let mut bad_start: Option<f64> = None;
        let mut last_bad = 0.0_f64;
        for pt in &pin.path {
            let t = pt[0];
            let conf = pt[5];
            if conf < 0.5 {
                if bad_start.is_none() {
                    bad_start = Some(t);
                }
                last_bad = t;
            } else if let Some(start) = bad_start.take()
                && last_bad - start > 0.3
            {
                out.push(
                    Finding::new(
                        "track_lost",
                        Severity::Warn,
                        format!(
                            "{} loses track confidence (<0.5) from {:.2}s to {:.2}s.",
                            ctx.format_item_name(Some(&layer.name)),
                            start,
                            last_bad
                        ),
                    )
                    .with_item(layer.id.clone())
                    .with_span(start, last_bad)
                    .with_fix(FixSpec::hint(
                        "Track it again, or end or fade the pinned layer before that stretch.",
                    )),
                );
                break;
            }
        }
        if let Some(start) = bad_start
            && last_bad - start > 0.3
        {
            out.push(
                Finding::new(
                    "track_lost",
                    Severity::Warn,
                    format!(
                        "{} loses track confidence (<0.5) from {:.2}s to {:.2}s.",
                        ctx.format_item_name(Some(&layer.name)),
                        start,
                        last_bad
                    ),
                )
                .with_item(layer.id.clone())
                .with_span(start, last_bad)
                .with_fix(FixSpec::hint(
                    "Track it again, or end or fade the pinned layer before that stretch.",
                )),
            );
        }
    }
    out
}

/// `head_cut_off`: person >=40% of frame height has head cut off at top edge for >=1s.
pub fn check_head_cut_off(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if ctx.people.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for item in &view.items {
        if !is_media(item) {
            continue;
        }
        let Some(src) = item.src.as_deref() else {
            continue;
        };
        let Some(people) = ctx.people.get(src) else {
            continue;
        };
        let (item_start, _) = item_time_span(view, item);
        let mut bad_start: Option<f64> = None;
        let mut bad_end = 0.0_f64;
        for s in &people.samples {
            let tall_body = s.bodies.iter().any(|b| b[3] >= 0.40);
            if s.head_cut && tall_body {
                if bad_start.is_none() {
                    bad_start = Some(s.t);
                }
                bad_end = s.t;
            } else if let Some(st) = bad_start.take()
                && bad_end - st >= 1.0
            {
                out.push(
                    Finding::new(
                        "head_cut_off",
                        Severity::Warn,
                        format!(
                            "{} cuts off a person's head at the top edge for {:.2}s.",
                            ctx.format_item_name(Some(&item.name)),
                            bad_end - st
                        ),
                    )
                    .with_item(item.id.clone())
                    .with_span(item_start + st, item_start + bad_end)
                    .with_fix(FixSpec::FrameShot {
                        item_id: item.id.clone(),
                        text: "Tilt or pan the crop upward so the person's head stays in frame."
                            .to_string(),
                        auto: true,
                    }),
                );
                break;
            }
        }
        if let Some(st) = bad_start
            && bad_end - st >= 1.0
        {
            out.push(
                Finding::new(
                    "head_cut_off",
                    Severity::Warn,
                    format!(
                        "{} cuts off a person's head at the top edge for {:.2}s.",
                        ctx.format_item_name(Some(&item.name)),
                        bad_end - st
                    ),
                )
                .with_item(item.id.clone())
                .with_span(item_start + st, item_start + bad_end)
                .with_fix(FixSpec::FrameShot {
                    item_id: item.id.clone(),
                    text: "Tilt or pan the crop upward so the person's head stays in frame."
                        .to_string(),
                    auto: true,
                }),
            );
        }
    }
    out
}

/// `low_fps_motion`: large clip (>=20% frame) showing <12 new frames/s while moving on screen.
pub fn check_low_fps_motion(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for item in &view.items {
        if item.kind != "video" || view.is_helper_layer(item) {
            continue;
        }
        let Some(layer) = view.layer_of(&item.id) else {
            continue;
        };
        let src_fps = layer.media_frame_rate.unwrap_or(30.0);
        let rate = layer.media_speed.unwrap_or(1.0).abs().max(0.01);
        let eff_fps = src_fps * rate;
        if eff_fps >= 12.0 {
            continue;
        }
        for i in 0..view.times.len() {
            if item.samples.opacity[i] < 0.5 || view.frame_share(box_at(item, i)) < 0.20 {
                continue;
            }
            if view.speed_at(item, i) > view.width * 0.02 {
                out.push(
                    Finding::new(
                        "low_fps_motion",
                        Severity::Warn,
                        format!(
                            "{} plays at {:.1} effective fps while moving on screen.",
                            ctx.format_item_name(Some(&item.name)),
                            eff_fps
                        ),
                    )
                    .with_item(item.id.clone())
                    .with_time(view.times[i])
                    .with_measured(format!("{:.1} fps", eff_fps), ">= 12 fps")
                    .with_fix(FixSpec::hint(
                        "Keep low-fps footage still or raise mediaSpeed / use frame interpolation.",
                    )),
                );
                break;
            }
        }
    }
    out
}

/// `lone_zoom`: clip/image (8%..90% of frame) zooming >=12% in 0.5s (or crossing 1 width/s) over a still shot.
pub fn check_lone_zoom(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    let step_half = (0.5 * view.fps).round().max(1.0) as usize;

    for item in &view.items {
        if !is_media(item) || view.is_helper_layer(item) {
            continue;
        }
        let (item_start, item_end) = item_time_span(view, item);
        for i in 0..view.times.len() {
            let j = i + step_half;
            if j >= view.times.len() {
                break;
            }
            if item.samples.opacity[i] < 0.5 || item.samples.opacity[j] < 0.5 {
                continue;
            }
            let t = view.times[i];
            if t - item_start < 0.25 || item_end - view.times[j] < 0.25 {
                continue;
            }
            let bi = box_at(item, i);
            let bj = box_at(item, j);
            let fs = view.frame_share(bi);
            if !(0.08..=0.90).contains(&fs) {
                continue;
            }
            let growth = ((bj.width() / bi.width().max(1.0)) - 1.0)
                .abs()
                .max(((bj.height() / bi.height().max(1.0)) - 1.0).abs());
            let speed = view.speed_at(item, i);
            if growth < 0.12 && speed < view.width {
                continue;
            }
            let under_shot = view.items.iter().rev().find(|other| {
                other.id != item.id
                    && other.z < item.z
                    && other.samples.opacity[i] >= 0.5
                    && is_media(other)
                    && view.covers_frame(other)
            });
            let Some(under) = under_shot else {
                continue;
            };
            let blocked_by_flat = view.items.iter().any(|mid| {
                mid.z > under.z
                    && mid.z < item.z
                    && mid.samples.opacity[i] >= 0.85
                    && !is_media(mid)
                    && view.covers_frame(mid)
            });
            if blocked_by_flat {
                continue;
            }
            let under_moves = view.moving_at(under, view.times[i], None)
                || view.moving_at(under, view.times[j], None);
            if !under_moves {
                out.push(
                    Finding::new(
                        "lone_zoom",
                        Severity::Error,
                        format!(
                            "{} zooms {:.0}% over still footage {} at {:.2}s.",
                            ctx.format_item_name(Some(&item.name)),
                            growth * 100.0,
                            ctx.format_item_name(Some(&under.name)),
                            t
                        ),
                    )
                    .with_item(item.id.clone())
                    .with_other(under.id.clone())
                    .with_time(t)
                    .with_fix(FixSpec::hint(
                        "Move the background shot along with the overlay, or place a solid card behind it.",
                    )),
                );
                break;
            }
        }
    }
    out
}

/// `edge_linger`: moving painted layer seen >=50% in frame at some time lingers as a sliver (<25% of it & <15% frame) for >=0.3s at <0.25 width/s.
/// What stands still in a drawn place is at the edge because the camera goes by: no slide of its own.
pub fn check_edge_linger(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for item in &view.items {
        if item.kind == "group" || view.is_helper_layer(item) || view.is_perpetual(item) {
            continue;
        }
        let ever_half_in = (0..view.times.len())
            .any(|i| item.samples.opacity[i] >= 0.4 && view.inside_share(box_at(item, i)) >= 0.5);
        if !ever_half_in {
            continue;
        }
        let run_list = runs(view.times.len(), |i| {
            if item.samples.opacity[i] < 0.4 {
                return false;
            }
            let b = box_at(item, i);
            let inside = view.inside_share(b);
            if inside <= 0.0 || inside >= 0.25 {
                return false;
            }
            let vis_share = view.shown_share(item, i);
            if vis_share >= 0.15 || view.frame_share(view.visible_box_at(item, i)) >= 0.15 {
                return false;
            }
            if item.in_room && !view.moving_at(item, view.times[i], None) {
                return false;
            }
            view.speed_at(item, i) < 0.25
        });
        if let Some(r) = longest_run(&run_list) {
            let (start, end, dur) = run_times(view, r);
            if dur >= 0.3 {
                out.push(
                    Finding::new(
                        "edge_linger",
                        Severity::Error,
                        format!(
                            "{} lingers as a sliver at the frame edge for {:.2}s at {:.2}s.",
                            ctx.format_item_name(Some(&item.name)),
                            dur,
                            start
                        ),
                    )
                    .with_item(item.id.clone())
                    .with_span(start, end)
                    .with_fix(FixSpec::hint(
                        "Complete the slide off-screen faster or hide the layer once it exits.",
                    )),
                );
            }
        }
    }
    out
}

/// `transition_dip`: dissolve fades both shots at once so <85% of the frame stays covered.
pub fn check_transition_dip(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    const LO: f64 = 0.05;
    const HI: f64 = 0.95;
    const DIP_WINDOW: f64 = 1.0;
    const DIP_COVER: f64 = 0.85;
    const DIP_BLACK: f64 = 0.10;
    const DIP_DEEP: f64 = 0.40;
    const DIP_OVERLAP: f64 = 0.30;

    let mut out = Vec::new();
    let plate_list = plates(view);
    let span = (DIP_WINDOW * view.fps).round().max(1.0) as usize;

    for change in plate_changes(view) {
        let (Some(a), Some(b)) = (view.item_by_id(&change.from), view.item_by_id(&change.to))
        else {
            continue;
        };
        let floor = a.z.min(b.z);
        let mut worst: Option<(usize, f64)> = None;
        let mut low = 1.0_f64;
        let mut fade_a = 0usize;
        let mut fade_b = 0usize;
        let mut fade_both = 0usize;

        let lo_idx = change.index.saturating_sub(span);
        let hi_idx = (change.index + span).min(view.times.len().saturating_sub(1));
        for idx in lo_idx..=hi_idx {
            let mut through = 1.0_f64;
            for &p in &plate_list {
                if p.z >= floor && p.samples.opacity[idx] > 0.05 {
                    through *= 1.0 - (p.samples.opacity[idx] as f64).min(1.0);
                }
            }
            let cover = 1.0 - through;
            low = low.min(cover);
            let oa = a.samples.opacity[idx] as f64;
            let ob = b.samples.opacity[idx] as f64;
            let part_a = oa > LO && oa < HI;
            let part_b = ob > LO && ob < HI;
            if part_a {
                fade_a += 1;
            }
            if part_b {
                fade_b += 1;
            }
            if part_a && part_b {
                fade_both += 1;
                if cover < DIP_COVER && worst.is_none_or(|(_, wc)| cover < wc) {
                    worst = Some((idx, cover));
                }
            }
        }
        let Some((w_idx, w_cover)) = worst else {
            continue;
        };
        if low < DIP_BLACK {
            continue;
        }
        if low < DIP_DEEP && (fade_both as f64) < DIP_OVERLAP * (fade_a.min(fade_b) as f64) {
            continue;
        }
        let at = sec(view.times[w_idx]);
        out.push(
            Finding::new(
                "transition_dip",
                Severity::Warn,
                format!(
                    "The dissolve from {} to {} fades both at once: at {} s only {:.0}% of the frame is covered.",
                    ctx.format_item_name(Some(&a.name)),
                    ctx.format_item_name(Some(&b.name)),
                    at,
                    w_cover * 100.0
                ),
            )
            .with_item(b.id.clone())
            .with_items(vec![a.id.clone(), b.id.clone()])
            .with_time(at)
            .with_measured(format!("{:.0}%", w_cover * 100.0), ">= 85%")
            .with_fix(FixSpec::hint(
                "Keep the outgoing shot at 100% opacity while the incoming shot fades in over it.",
            )),
        );
    }
    out
}

/// `cut_mid_move`: hard cut of large layers chops a fast move (>=0.25 widths/s) while the other side is still.
pub fn check_cut_mid_move(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for ct in view.cuts() {
        let idx = view.frame_at(ct);
        if idx == 0 || idx + 1 >= view.times.len() {
            continue;
        }
        let prev = idx - 1;
        let outgoing = view.items.iter().find(|it| {
            !view.is_helper_layer(it)
                && it.samples.opacity[prev] >= 0.5
                && it.samples.opacity[idx] < 0.1
                && view.frame_share(box_at(it, prev)) >= 0.4
        });
        let incoming = view.items.iter().find(|it| {
            !view.is_helper_layer(it)
                && it.samples.opacity[prev] < 0.1
                && it.samples.opacity[idx] >= 0.5
                && view.frame_share(box_at(it, idx)) >= 0.4
        });
        let (Some(out_item), Some(in_item)) = (outgoing, incoming) else {
            continue;
        };
        let out_speed = view.speed_at(out_item, prev);
        let in_speed = view.speed_at(in_item, idx);
        let fast = view.width * 0.25;
        let in_started_on_cut = view.starts_with_cut(in_item, idx);
        if out_speed >= fast && in_speed < fast * 0.2 {
            out.push(
                Finding::new(
                    "cut_mid_move",
                    Severity::Warn,
                    format!(
                        "Hard cut at {:.2}s chops a fast move on {} into still {}.",
                        ct,
                        ctx.format_item_name(Some(&out_item.name)),
                        ctx.format_item_name(Some(&in_item.name))
                    ),
                )
                .with_item(out_item.id.clone())
                .with_other(in_item.id.clone())
                .with_time(ct)
                .with_fix(FixSpec::hint(
                    "Let the move settle before cutting, or carry motion into the next shot.",
                )),
            );
        } else if in_speed >= fast && out_speed < fast * 0.2 && !in_started_on_cut {
            out.push(
                Finding::new(
                    "cut_mid_move",
                    Severity::Warn,
                    format!(
                        "Hard cut at {:.2}s enters mid-move on {} from still {}.",
                        ct,
                        ctx.format_item_name(Some(&in_item.name)),
                        ctx.format_item_name(Some(&out_item.name))
                    ),
                )
                .with_item(in_item.id.clone())
                .with_other(out_item.id.clone())
                .with_time(ct)
                .with_fix(FixSpec::hint(
                    "Start the incoming move on the cut frame or ease out of the outgoing shot.",
                )),
            );
        }
    }
    out
}

/// `frozen_screen`: screenshot >=8% of frame stays static for >=2.5s without motion or overlay motion.
pub fn check_frozen_screen(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    let diag = view.width.hypot(view.height);
    for item in &view.items {
        if item.kind != "image" {
            continue;
        }
        let is_screen = item
            .src
            .as_deref()
            .and_then(|s| ctx.media_sizes.get(s))
            .map(|m| m.is_screenshot)
            .unwrap_or(false)
            || item.name.to_ascii_lowercase().contains("screenshot");
        if !is_screen {
            continue;
        }
        let run_list = runs(view.times.len(), |i| {
            if item.samples.opacity[i] < 0.5 || view.frame_share(box_at(item, i)) < 0.08 {
                return false;
            }
            let moves = view.speed_at(item, i) >= diag * 0.006;
            let ib = box_at(item, i);
            let overlay_moves = view.items.iter().any(|other| {
                other.id != item.id
                    && other.z > item.z
                    && other.samples.opacity[i] >= 0.25
                    && view.moving_at(other, view.times[i], None)
                    && area(intersection(ib, view.visible_box_at(other, i))) > 0.0
            });
            !moves && !overlay_moves
        });
        if let Some(r) = longest_run(&run_list) {
            let (start, end, dur) = run_times(view, r);
            if dur >= 2.5 {
                out.push(
                    Finding::new(
                        "frozen_screen",
                        Severity::Warn,
                        format!(
                            "Screenshot {} sits static for {:.2}s (limit 2.5s).",
                            ctx.format_item_name(Some(&item.name)),
                            dur
                        ),
                    )
                    .with_item(item.id.clone())
                    .with_span(start, end)
                    .with_fix(FixSpec::hint(
                        "Add a gentle push into the focal area or animate a callout over it.",
                    )),
                );
            }
        }
    }
    out
}

/// `screen_unreadable`: screenshot drawn at <55% of its source width for >1.5s without a 1.4x push.
pub fn check_screen_unreadable(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for item in &view.items {
        if !is_media(item) {
            continue;
        }
        let Some(src) = item.src.as_deref() else {
            continue;
        };
        let Some(size) = ctx.media_sizes.get(src) else {
            continue;
        };
        if !size.is_screenshot || size.width <= 0.0 {
            continue;
        }
        let mut min_w = f64::INFINITY;
        let mut max_w = 0.0_f64;
        for i in 0..view.times.len() {
            if item.samples.opacity[i] < 0.5 {
                continue;
            }
            let w = box_at(item, i).width();
            min_w = min_w.min(w);
            max_w = max_w.max(w);
        }
        if min_w.is_finite() && max_w / min_w.max(1.0) >= 1.4 {
            continue;
        }
        let run_list = runs(view.times.len(), |i| {
            item.samples.opacity[i] >= 0.5 && (box_at(item, i).width() / size.width) < 0.55
        });
        if let Some(r) = longest_run(&run_list) {
            let (start, end, dur) = run_times(view, r);
            if dur > 1.5 {
                out.push(
                    Finding::new(
                        "screen_unreadable",
                        Severity::Warn,
                        format!(
                            "Screenshot {} is shrunk below 55% of its native width for {:.2}s.",
                            ctx.format_item_name(Some(&item.name)),
                            dur
                        ),
                    )
                    .with_item(item.id.clone())
                    .with_span(start, end)
                    .with_fix(FixSpec::hint("Scale up or crop into the key UI section.")),
                );
            }
        }
    }
    out
}

/// `out_of_sync`: heard voice from a synced clip mismatches the video clip's source moment by >0.25s.
pub fn check_out_of_sync(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if view.clip_links.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let audio_layers: Vec<&Layer> = view
        .scene
        .layers
        .iter()
        .filter(|l| {
            matches!(l.layer_type, LayerType::Audio | LayerType::Video)
                && l.visible
                && l.volume > 0.01
                && !l.src.is_empty()
        })
        .collect();
    let video_items: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|i| i.kind == "video" && i.src.is_some())
        .collect();

    for v in &video_items {
        let Some(v_src) = v.src.as_deref() else {
            continue;
        };
        let Some(v_layer) = view.layer_of(&v.id) else {
            continue;
        };
        if (v_layer.media_speed.unwrap_or(1.0) - 1.0).abs() > 0.05
            || v_layer.media_reverse.unwrap_or(false)
        {
            continue;
        }
        let (v_start, v_end) = item_time_span(view, v);
        for a in &audio_layers {
            if a.id == v.id {
                continue;
            }
            let Some(lag) = link_lag(Some(&view.clip_links), &a.src, v_src) else {
                continue;
            };
            let (a_start, a_end) = layer_span(a, view.duration);
            let overlap_start = v_start.max(a_start);
            let overlap_end = v_end.min(a_end);
            if overlap_end - overlap_start < 1.0 {
                continue;
            }
            let mid = (overlap_start + overlap_end) * 0.5;
            let idx = view.frame_at(mid);
            if view.frame_share(box_at(v, idx)) < 0.25 {
                continue;
            }
            let vt = media_sound_time(v_layer, mid);
            let at = media_sound_time(a, mid);
            let expected_vt = at + lag;
            let drift = vt - expected_vt;
            if drift.abs() > 0.25 {
                let new_offset = (v_layer.media_offset - drift).max(0.0);
                let mut props = BTreeMap::new();
                props.insert("mediaOffset".to_string(), json!(round2(new_offset)));
                out.push(
                    Finding::new(
                        "out_of_sync",
                        Severity::Error,
                        format!(
                            "{} is {:.2}s out of sync with synced audio {}.",
                            ctx.format_item_name(Some(&v.name)),
                            drift,
                            ctx.format_item_name(Some(&a.name))
                        ),
                    )
                    .with_item(v.id.clone())
                    .with_other(a.id.clone())
                    .with_time(mid)
                    .with_measured(format!("{:+.2}s", drift), "within +/- 0.25s")
                    .with_fix(FixSpec::Item {
                        item_id: v.id.clone(),
                        properties: props,
                        auto: true,
                        why: Some("Retime mediaOffset to match the synced audio.".to_string()),
                    }),
                );
                break;
            }
        }
    }
    out
}
