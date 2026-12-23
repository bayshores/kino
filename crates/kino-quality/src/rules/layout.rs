//! Layout rules: `overlap`, `safe_zone`, `centered_run`, `card_grid`, `accent_stripe`,
//! `glow_blob_pill`, `covered_layer`, `type_covered`, `cut_off_at_rest`, `lopsided`,
//! `monotone_caption_layout`.

use kino_schema::LayerType;
use std::collections::{HashMap, HashSet};

use crate::check_view::{
    CheckView, ViewItem, area, at_full_opacity, box_at, intersection, longest_run, overlap_area,
    round_box, runs, sec,
};
use crate::techniques::covered_at;
use crate::types::{CheckContext, FadeChange, Finding, FixSpec, Rect, SampleRun, Severity};

/// Safe zone rectangle and source description.
pub fn safe_rect(view: &CheckView) -> (Rect, &'static str) {
    if view.is_portrait() {
        let side = (120.0 / 1080.0) * view.width;
        let top = (270.0 / 1920.0) * view.height;
        let bottom = (707.0 / 1920.0) * view.height;
        (
            Rect::new(side, top, view.width - side, view.height - bottom),
            "Reels and TikTok interface areas from third-party measurements, unverified, 2026-10",
        )
    } else {
        let inset_x = 0.05 * view.width;
        let inset_y = 0.05 * view.height;
        (
            Rect::new(
                inset_x,
                inset_y,
                view.width - inset_x,
                view.height - inset_y,
            ),
            "EBU R95 graphics-safe area, 5% each side",
        )
    }
}

fn protected_items(view: &CheckView) -> Vec<&ViewItem> {
    let mut out = view.reading_texts();
    let ids: HashSet<&str> = out.iter().map(|i| i.id.as_str()).collect();
    for item in &view.items {
        if !ids.contains(item.id.as_str())
            && matches!(item.role.as_deref(), Some("logo" | "cta"))
            && !item.is_mask
        {
            out.push(item);
        }
    }
    out
}

fn persistence_severity(run: SampleRun) -> Severity {
    if run.length <= 2 {
        Severity::Info
    } else {
        Severity::Error
    }
}

fn clipped_share(view: &CheckView, item: &ViewItem, idx: usize) -> (f64, Option<String>) {
    let mut rect = box_at(item, idx);
    let whole = rect.area();
    if whole <= 0.0 || item.clip_ids.is_empty() {
        return (1.0, None);
    }
    let mut clip_id = None;
    let mut least = f64::INFINITY;
    for cid in &item.clip_ids {
        let Some(clip) = view.item_by_id(cid) else {
            continue;
        };
        let kept = overlap_area(box_at(item, idx), box_at(clip, idx));
        if kept < least {
            least = kept;
            clip_id = Some(cid.clone());
        }
        rect = intersection(rect, box_at(clip, idx));
    }
    (rect.area() / whole, clip_id)
}

fn unfaded_cause(view: &CheckView, item: &ViewItem, run: SampleRun) -> Option<FadeChange> {
    let from = view.times[run.from];
    let to = view.times[run.to];
    let tweens = view.tweens_of(&item.id);
    let hides =
        |tw: &&crate::types::ViewTween| tw.keys.iter().any(|k| k == "opacity" || k == "reveal");
    if let Some(exit) = tweens
        .iter()
        .copied()
        .rfind(|tw| tw.kind == "out" && tw.end <= from + 1e-6)
    {
        let other_hides = tweens.iter().any(|tw| {
            tw.id != exit.id && hides(tw) && tw.end <= from + 1e-6 && tw.start >= exit.start - 1e-6
        });
        if !hides(&exit) && !other_hides {
            return Some(FadeChange {
                item_id: item.id.clone(),
                tween_id: Some(exit.id.clone()),
                mode: "out".to_string(),
                start: exit.start,
                end: exit.end,
                unblur: false,
            });
        }
    }
    if let Some(ent) = tweens
        .iter()
        .copied()
        .find(|tw| tw.kind == "in" && tw.start >= to - 1e-6)
    {
        let other_hides = tweens.iter().any(|tw| {
            tw.id != ent.id
                && hides(tw)
                && tw.kind == "in"
                && tw.start <= ent.start + 1e-6
                && tw.start >= to - 1e-6
        });
        if !hides(&ent) && !other_hides {
            return Some(FadeChange {
                item_id: item.id.clone(),
                tween_id: Some(ent.id.clone()),
                mode: "in".to_string(),
                start: ent.start,
                end: ent.end,
                unblur: ent.keys.iter().any(|k| k == "blur"),
            });
        }
    }
    None
}

fn stack_fix(
    view: &CheckView,
    lower: &ViewItem,
    upper: &ViewItem,
    run: SampleRun,
) -> Option<FixSpec> {
    let one = view.visible_box_at(lower, run.to);
    let two = view.visible_box_at(upper, run.to);
    let height = one.height().min(two.height());
    if (one.x0 - two.x0).abs() + (one.y0 - two.y0).abs() < 0.1 * height {
        return None;
    }
    let gap = (0.25 * height).round();
    let margin = 0.05 * view.height;
    let mut below = f64::NEG_INFINITY;
    let mut above = f64::INFINITY;
    let mut top = f64::INFINITY;
    let mut bottom = f64::NEG_INFINITY;
    for idx in run.from..=run.to {
        let a = view.visible_box_at(lower, idx);
        let b = view.visible_box_at(upper, idx);
        below = below.max(a.y1 + gap - b.y0);
        above = above.min(a.y0 - gap - b.y1);
        top = top.min(b.y0);
        bottom = bottom.max(b.y1);
    }
    let dy = if bottom + below <= view.height - margin {
        Some(below)
    } else if top + above >= margin {
        Some(above)
    } else {
        None
    }?;
    Some(FixSpec::Move {
        item_id: upper.id.clone(),
        dx: 0.0,
        dy: dy.round(),
        auto: true,
        why: Some(format!(
            "moved {}px {} the other text",
            dy.abs().round() as i32,
            if dy > 0.0 { "below" } else { "above" }
        )),
    })
}

/// `overlap`: unintended overlap, covering, or clipping of text or logos.
pub fn overlap(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut findings = Vec::new();
    let guarded: Vec<&ViewItem> = protected_items(view)
        .into_iter()
        .filter(|i| !i.allow_overlap)
        .collect();
    let count = view.times.len();

    // 1. Text/logo over text/logo
    for a in 0..guarded.len() {
        for b in (a + 1)..guarded.len() {
            let (lower, upper) = if guarded[a].z < guarded[b].z {
                (guarded[a], guarded[b])
            } else {
                (guarded[b], guarded[a])
            };
            if lower.text.is_none() && upper.text.is_none() {
                continue;
            }
            let run = longest_run(&runs(count, |idx| {
                if lower.samples.opacity[idx] < 0.5 || upper.samples.opacity[idx] < 0.5 {
                    return false;
                }
                let one = view.visible_box_at(lower, idx);
                let two = view.visible_box_at(upper, idx);
                let shared = overlap_area(one, two);
                shared > 0.0 && shared >= 0.02 * one.area().min(two.area())
            }));
            let Some(run) = run else { continue };
            let mut causes = Vec::new();
            if let Some(c) = unfaded_cause(view, upper, run) {
                causes.push(c);
            }
            if let Some(c) = unfaded_cause(view, lower, run) {
                causes.push(c);
            }
            let fix = if !causes.is_empty() {
                FixSpec::Fades {
                    changes: causes,
                    auto: true,
                }
            } else {
                stack_fix(view, lower, upper, run).unwrap_or_else(|| {
                    FixSpec::hint(format!(
                        "Move one of them, or set allowOverlap on {} if the overlap is on purpose.",
                        ctx.format_item_name(Some(&upper.name))
                    ))
                })
            };
            let inter = intersection(
                view.visible_box_at(upper, run.from),
                view.visible_box_at(lower, run.from),
            );
            findings.push(
                Finding::new(
                    "overlap",
                    persistence_severity(run),
                    format!(
                        "{} overlaps {} from {}s to {}s.",
                        ctx.format_item_name(Some(&upper.name)),
                        ctx.format_item_name(Some(&lower.name)),
                        sec(view.times[run.from]),
                        sec(view.times[run.to])
                    ),
                )
                .with_item(&upper.id)
                .with_other(&lower.id)
                .with_span(sec(view.times[run.from]), sec(view.times[run.to]))
                .with_bbox(round_box(inter))
                .with_measured(
                    format!("{}s overlapping", sec(run.length as f64 / view.fps)),
                    "no overlap",
                )
                .with_fix(fix),
            );
        }
    }

    // 2. Opaque non-full-frame layer covering text/logo
    let guarded_ids: HashSet<&str> = guarded.iter().map(|i| i.id.as_str()).collect();
    let covers: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|i| {
            i.painted && i.opaque && !i.is_mask && !i.allow_overlap && !view.covers_frame(i)
        })
        .collect();
    for &target in &guarded {
        for &cover in &covers {
            if cover.z <= target.z
                || cover.id == target.id
                || guarded_ids.contains(cover.id.as_str())
            {
                continue;
            }
            let run = longest_run(&runs(count, |idx| {
                if target.samples.opacity[idx] < 0.5 || cover.samples.opacity[idx] < 0.5 {
                    return false;
                }
                let b = view.visible_box_at(target, idx);
                let shared = overlap_area(b, view.visible_box_at(cover, idx));
                shared > 0.0 && shared >= 0.15 * b.area()
            }));
            let Some(run) = run else { continue };
            let inter = intersection(
                view.visible_box_at(target, run.from),
                view.visible_box_at(cover, run.from),
            );
            findings.push(
                Finding::new(
                    "overlap",
                    persistence_severity(run),
                    format!(
                        "{} is drawn over {} and hides part of it from {}s to {}s.",
                        ctx.format_item_name(Some(&cover.name)),
                        ctx.format_item_name(Some(&target.name)),
                        sec(view.times[run.from]),
                        sec(view.times[run.to])
                    ),
                )
                .with_item(&target.id)
                .with_other(&cover.id)
                .with_span(sec(view.times[run.from]), sec(view.times[run.to]))
                .with_bbox(round_box(inter))
                .with_measured(
                    format!("{}s hidden", sec(run.length as f64 / view.fps)),
                    "not hidden",
                )
                .with_fix(FixSpec::hint(format!(
                    "Move {} below {} in the layer order, move it aside, or set allowOverlap.",
                    ctx.format_item_name(Some(&cover.name)),
                    ctx.format_item_name(Some(&target.name))
                ))),
            );
        }
    }

    // 3. Clipped at rest by parent group or mask
    for &target in &guarded {
        if target.clip_ids.is_empty() {
            continue;
        }
        let run = longest_run(&runs(count, |idx| {
            if !at_full_opacity(target, idx) || view.moving_at(target, view.times[idx], None) {
                return false;
            }
            let (share, _) = clipped_share(view, target, idx);
            share > 0.0 && share < 0.95
        }));
        let Some(run) = run else { continue };
        let (share, clip_id) = clipped_share(view, target, run.from);
        let clip_name = clip_id
            .as_deref()
            .and_then(|id| view.item_by_id(id))
            .map(|c| ctx.format_item_name(Some(&c.name)))
            .unwrap_or_else(|| "its group".to_string());
        let mut f = Finding::new(
            "overlap",
            persistence_severity(run),
            format!(
                "{} is cut off by {clip_name} ({}% hidden) while it is still.",
                ctx.format_item_name(Some(&target.name)),
                ((1.0 - share) * 100.0).round() as i32
            ),
        )
        .with_item(&target.id)
        .with_span(sec(view.times[run.from]), sec(view.times[run.to]))
        .with_bbox(round_box(box_at(target, run.from)))
        .with_measured(
            format!("{}% cut off", ((1.0 - share) * 100.0).round() as i32),
            "fully shown at rest",
        )
        .with_fix(FixSpec::hint(
            "Make the group or mask larger, or move the layer inside it.",
        ));
        if let Some(cid) = clip_id {
            f = f.with_other(cid);
        }
        findings.push(f);
    }

    findings
}

/// `safe_zone`: text, logo, and CTA stay inside the safe zone while at rest. What a camera goes by
/// leaves the picture on purpose.
pub fn safe_zone(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut findings = Vec::new();
    let (safe, zone_source) = safe_rect(view);
    let safe_w = safe.width();
    let safe_h = safe.height();
    let margin = (4.0 * view.scale_of()).round().max(2.0);

    for item in protected_items(view) {
        let judged = |idx: usize| -> bool {
            at_full_opacity(item, idx)
                && !view.moving_at(item, view.times[idx], None)
                && view.passing_at(item, idx).is_none()
                && view.inside_share(box_at(item, idx)) > 0.0
        };
        let outside = |idx: usize| -> bool {
            if !judged(idx) {
                return false;
            }
            let b = box_at(item, idx);
            b.x0 < safe.x0 - 0.5
                || b.y0 < safe.y0 - 0.5
                || b.x1 > safe.x1 + 0.5
                || b.y1 > safe.y1 + 0.5
        };
        let spans = runs(view.times.len(), outside);
        let Some(run) = longest_run(&spans) else {
            continue;
        };
        // The last frames of a camera that slows down past it are no rest.
        let passed = run.from > 0 && view.passing_at(item, run.from - 1).is_some();
        if passed && (run.length as f64) < 0.5 * view.fps {
            continue;
        }

        let union_of = |pred: &dyn Fn(usize) -> bool| -> Rect {
            let mut x0 = f64::INFINITY;
            let mut y0 = f64::INFINITY;
            let mut x1 = f64::NEG_INFINITY;
            let mut y1 = f64::NEG_INFINITY;
            for i in 0..view.times.len() {
                if !pred(i) {
                    continue;
                }
                let b = box_at(item, i);
                x0 = x0.min(b.x0);
                y0 = y0.min(b.y0);
                x1 = x1.max(b.x1);
                y1 = y1.max(b.y1);
            }
            Rect::new(x0, y0, x1, y1)
        };
        let all = union_of(&judged);
        let out_box = union_of(&outside);
        let longest_box = box_at(item, run.from);
        let fits = longest_box.width() <= safe_w && longest_box.height() <= safe_h;
        let together = all.width() <= safe_w && all.height() <= safe_h;

        let room_x = (safe_w - all.width()).min(margin).max(0.0);
        let room_y = (safe_h - all.height()).min(margin).max(0.0);
        let dx = if out_box.x0 < safe.x0 {
            safe.x0 - out_box.x0 + room_x
        } else if out_box.x1 > safe.x1 {
            safe.x1 - out_box.x1 - room_x
        } else {
            0.0
        };
        let dy = if out_box.y0 < safe.y0 {
            safe.y0 - out_box.y0 + room_y
        } else if out_box.y1 > safe.y1 {
            safe.y1 - out_box.y1 - room_y
        } else {
            0.0
        };
        let placed = view
            .tweens_of(&item.id)
            .iter()
            .any(|tw| tw.kind == "custom" && tw.keys.iter().any(|k| k == "x" || k == "y"));

        let fix = if !fits {
            FixSpec::hint(format!(
                "It is larger than the safe zone ({}x{}); make it smaller.",
                safe_w.round() as i32,
                safe_h.round() as i32
            ))
        } else if !together {
            let over = |span: f64, room: f64| (span - room).round().max(0.0) as i32;
            let (wide, tall) = (over(all.width(), safe_w), over(all.height(), safe_h));
            let by = match (wide, tall) {
                (wide, 0) => format!("{wide} px wider"),
                (0, tall) => format!("{tall} px taller"),
                _ => format!("{wide} px wider and {tall} px taller"),
            };
            FixSpec::hint(format!(
                "Its places at rest are {by} together than the safe zone; shorten its move or make it smaller.",
            ))
        } else {
            FixSpec::Move {
                item_id: item.id.clone(),
                dx: dx.round(),
                dy: dy.round(),
                auto: !placed,
                why: Some("move inside safe zone".to_string()),
            }
        };

        let past = [
            ("left", safe.x0 - out_box.x0),
            ("top", safe.y0 - out_box.y0),
            ("right", out_box.x1 - safe.x1),
            ("bottom", out_box.y1 - safe.y1),
        ];
        let past: Vec<String> = (past.iter())
            .filter(|(_, by)| *by > 0.5)
            .map(|(side, by)| format!("{} px past the {side} edge", by.ceil() as i32))
            .collect();

        findings.push(
            Finding::new(
                "safe_zone",
                persistence_severity(run),
                format!(
                    "{} goes {} of the safe zone ({zone_source}) from {}s to {}s, so a TV or app may cut or cover it.",
                    ctx.format_item_name(Some(&item.name)),
                    past.join(" and "),
                    sec(view.times[run.from]),
                    sec(view.times[run.to])
                ),
            )
            .with_item(&item.id)
            .with_span(sec(view.times[run.from]), sec(view.times[run.to]))
            .with_bbox(round_box(longest_box))
            .with_measured(
                format!("{:?}", round_box(out_box)),
                format!("{:?}", round_box(safe)),
            )
            .with_fix(fix),
        );
    }
    findings
}

/// `centered_run`: not everything centered in 3 sections in a row.
pub fn centered_run(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let primary_texts: Vec<&ViewItem> = view
        .primary_items()
        .into_iter()
        .filter(|i| i.text.is_some())
        .collect();
    let sections = view.sections();
    let mut streak = Vec::new();
    let mut longest = Vec::new();

    for section in sections {
        let from = view.frame_at(section.start);
        let to = view.frame_at(section.end).saturating_sub(1).max(from);
        let shown: Vec<&ViewItem> = primary_texts
            .iter()
            .copied()
            .filter(|it| (from..=to).any(|i| it.samples.opacity[i] >= 0.5))
            .collect();
        if shown.is_empty() {
            continue;
        }
        let all_centered = shown.iter().all(|it| {
            let idx = (from..=to)
                .find(|&i| it.samples.opacity[i] >= 0.5)
                .unwrap_or(from);
            let b = box_at(it, idx);
            it.text_align.as_deref() == Some("center")
                && ((b.x0 + b.x1) * 0.5 - view.width * 0.5).abs() <= 0.02 * view.width
        });
        if all_centered {
            streak.push(section);
            if streak.len() > longest.len() {
                longest = streak.clone();
            }
        } else {
            streak.clear();
        }
    }
    if longest.len() < 3 {
        return Vec::new();
    }
    let start = sec(longest[0].start);
    let end = sec(longest.last().unwrap().end);
    vec![
        Finding::new(
            "centered_run",
            Severity::Warn,
            format!(
                "Everything is centered in {} sections in a row ({start}s to {end}s) in \"{}\".",
                longest.len(),
                view.scene_name
            ),
        )
        .with_span(start, end)
        .with_measured(
            format!("{} sections centered", longest.len()),
            "at most 2 in a row",
        )
        .with_fix(FixSpec::hint(
            "Left-align or offset one section's text to give the layout a direction.",
        )),
    ]
}

fn is_card_shape(item: &ViewItem) -> bool {
    matches!(item.kind, LayerType::Rectangle | LayerType::Group)
        && item.painted
        && item.radius > 0.0
        && item.rest_width > 0.0
        && item.rest_height > 0.0
}

fn near_rel(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol * a.abs().max(b.abs()).max(1.0)
}

/// `card_grid`: no identical rounded card grids (3+ identical cards in a row or column).
pub fn card_grid(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let cards: Vec<&ViewItem> = view.items.iter().filter(|i| is_card_shape(i)).collect();
    if cards.len() < 3 {
        return Vec::new();
    }
    let step = (view.fps * 0.5).round().max(1.0) as usize;
    let mut idx = 0;
    while idx < view.times.len() {
        let shown: Vec<&ViewItem> = cards
            .iter()
            .copied()
            .filter(|i| i.samples.opacity[idx] >= 0.5)
            .collect();
        for &first in &shown {
            let same: Vec<&ViewItem> = shown
                .iter()
                .copied()
                .filter(|it| {
                    near_rel(it.rest_width, first.rest_width, 0.02)
                        && near_rel(it.rest_height, first.rest_height, 0.02)
                        && near_rel(it.radius, first.radius, 0.05)
                })
                .collect();
            let fb = box_at(first, idx);
            let row: Vec<&ViewItem> = same
                .iter()
                .copied()
                .filter(|it| (box_at(it, idx).y0 - fb.y0).abs() <= 0.02 * view.height)
                .collect();
            let col: Vec<&ViewItem> = same
                .iter()
                .copied()
                .filter(|it| (box_at(it, idx).x0 - fb.x0).abs() <= 0.02 * view.width)
                .collect();
            let (line, dir) = if row.len() >= 3 {
                (row, "row")
            } else if col.len() >= 3 {
                (col, "column")
            } else {
                continue;
            };
            let names = line
                .iter()
                .take(4)
                .map(|i| ctx.format_item_name(Some(&i.name)))
                .collect::<Vec<_>>()
                .join(", ");
            return vec![Finding::new(
                "card_grid",
                Severity::Warn,
                format!(
                    "{} identical rounded cards ({names}) sit in a {dir}; identical card grids are a common generic look.",
                    line.len()
                ),
            )
            .with_item(&first.id)
            .with_items(line.iter().map(|i| i.id.clone()).collect())
            .with_time(sec(view.times[idx]))
            .with_measured(format!("{} identical cards", line.len()), "varied layout")
            .with_fix(FixSpec::hint(
                "Give one card more weight, change the sizes, or show them one at a time.",
            ))];
        }
        idx += step;
    }
    Vec::new()
}

/// `accent_stripe`: no thin left-edge accent stripes beside cards or text.
pub fn accent_stripe(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let s = view.scale_of();
    let stripes: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|i| {
            i.kind == LayerType::Rectangle
                && i.role.as_deref() != Some("ui")
                && i.painted
                && i.rest_width > 0.0
                && i.rest_width <= 12.0 * s
                && i.rest_height >= 3.0 * i.rest_width
        })
        .collect();
    let step = (view.fps * 0.5).round().max(1.0) as usize;
    let mut findings = Vec::new();
    for stripe in stripes {
        let mut idx = 0;
        while idx < view.times.len() {
            if stripe.samples.opacity[idx] >= 0.5 {
                let b = box_at(stripe, idx);
                let h = b.height();
                if let Some(partner) = view.items.iter().find(|other| {
                    if other.id == stripe.id || other.samples.opacity[idx] < 0.5 {
                        return false;
                    }
                    let t = box_at(other, idx);
                    let shared = b.y1.min(t.y1) - b.y0.max(t.y0);
                    if shared < 0.6 * h {
                        return false;
                    }
                    if is_card_shape(other) && t.width() > 6.0 * b.width() {
                        return b.x0 >= t.x0 - 1.0 && b.x0 - t.x0 <= 0.08 * t.width();
                    }
                    if other.text.is_some() {
                        return t.x0 - b.x1 >= 0.0
                            && t.x0 - b.x1 <= 24.0 * s
                            && shared >= 0.6 * t.height();
                    }
                    false
                }) {
                    findings.push(
                        Finding::new(
                            "accent_stripe",
                            Severity::Warn,
                            format!(
                                "{} is a thin accent stripe on the left edge of {}, a common generic look.",
                                ctx.format_item_name(Some(&stripe.name)),
                                ctx.format_item_name(Some(&partner.name))
                            ),
                        )
                        .with_item(&stripe.id)
                        .with_other(&partner.id)
                        .with_time(sec(view.times[idx]))
                        .with_bbox(round_box(b))
                        .with_measured(
                            format!("{}px stripe", b.width().round() as i32),
                            "no left-edge accent stripe",
                        )
                        .with_fix(FixSpec::hint(
                            "Remove the stripe, or mark emphasis with type size, weight, or color instead.",
                        )),
                    );
                    break;
                }
            }
            idx += step;
        }
    }
    findings
}

/// `glow_blob_pill`: not glow + blurred blob + pill button all together.
pub fn glow_blob_pill(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let s = view.scale_of();
    let frame_a = view.frame_area();
    let glow = view.items.iter().find(|i| {
        i.shadow
            .as_ref()
            .is_some_and(|sh| sh.blur >= 16.0 * s && sh.x.abs() <= 4.0 * s && sh.y.abs() <= 4.0 * s)
    });
    let blob = view.items.iter().find(|i| {
        if i.is_mask {
            return false;
        }
        let largest = (0..view.times.len())
            .filter(|&idx| i.samples.opacity[idx] > 0.05)
            .map(|idx| area(box_at(i, idx)))
            .fold(0.0_f64, f64::max);
        (i.blur >= 30.0 * s && largest >= 0.05 * frame_a)
            || (i.kind == LayerType::Ellipse
                && i.fill.as_ref().is_some_and(crate::check_view::is_gradient)
                && largest >= 0.1 * frame_a)
    });
    let texts: Vec<&ViewItem> = view.items.iter().filter(|i| i.text.is_some()).collect();
    let pill = view.items.iter().find(|i| {
        if !matches!(i.kind, LayerType::Rectangle | LayerType::Group) || !i.painted {
            return false;
        }
        let short = i.rest_width.min(i.rest_height);
        if short < 24.0 * s || i.radius < 0.45 * short || i.rest_width < 2.0 * i.rest_height {
            return false;
        }
        let slack = 2.0 * s;
        texts.iter().any(|txt| {
            (0..view.times.len()).any(|idx| {
                if i.samples.opacity[idx] < 0.5 || txt.samples.opacity[idx] < 0.5 {
                    return false;
                }
                let b = box_at(i, idx);
                let inner = box_at(txt, idx);
                inner.x0 >= b.x0 - slack
                    && inner.x1 <= b.x1 + slack
                    && inner.y0 >= b.y0 - slack
                    && inner.y1 <= b.y1 + slack
            })
        })
    });
    let (Some(glow), Some(blob), Some(pill)) = (glow, blob, pill) else {
        return Vec::new();
    };
    vec![Finding::new(
        "glow_blob_pill",
        Severity::Warn,
        format!(
            "\"{}\" combines a glow ({}), a blurred blob ({}) and a pill button ({}), the most common generic AI look.",
            view.scene_name,
            ctx.format_item_name(Some(&glow.name)),
            ctx.format_item_name(Some(&blob.name)),
            ctx.format_item_name(Some(&pill.name))
        ),
    )
    .with_item(&pill.id)
    .with_items(vec![glow.id.clone(), blob.id.clone(), pill.id.clone()])
    .with_measured("glow + blob + pill", "not all three")
    .with_fix(FixSpec::hint(
        "Drop at least one: a plain button, no glow, or a flat background.",
    ))]
}

/// `covered_layer`: a layer hidden for all its visible time by opaque layers above it.
pub fn covered_layer(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    const SOLID: f64 = 0.98;
    let can_cover = |item: &ViewItem| -> bool {
        if !item.painted
            || item.is_mask
            || item.keyed
            || item.allow_overlap
            || item.blend_mode != "normal"
        {
            return false;
        }
        if item.kind == LayerType::Video {
            let src = item.src.as_deref().unwrap_or("").to_ascii_lowercase();
            return src.ends_with(".mp4")
                || src.ends_with(".m4v")
                || src.ends_with(".mkv")
                || src.ends_with(".avi");
        }
        if item.kind == LayerType::Image {
            let src = item.src.as_deref().unwrap_or("").to_ascii_lowercase();
            return (src.ends_with(".jpg") || src.ends_with(".jpeg") || src.ends_with(".bmp"))
                && view.covers_frame(item);
        }
        item.kind == LayerType::Rectangle
            && item.fill.is_some()
            && item.paint_alpha.unwrap_or(1.0) >= SOLID
    };

    let covers: Vec<&ViewItem> = view.items.iter().filter(|i| can_cover(i)).collect();
    if covers.is_empty() {
        return Vec::new();
    }
    let mut findings = Vec::new();
    for target in &view.items {
        if !target.painted
            || target.is_mask
            || target.allow_overlap
            || matches!(target.kind, LayerType::Group | LayerType::Text)
            || target.role.as_deref() == Some("background")
            || target.scene_background
            || view.is_helper_layer(target)
        {
            continue;
        }
        let above: Vec<&ViewItem> = covers
            .iter()
            .copied()
            .filter(|c| c.parent_id == target.parent_id && c.z > target.z)
            .collect();
        if above.is_empty() {
            continue;
        }
        let mut seen = Vec::new();
        let mut peak = 0.0_f32;
        for idx in 0..view.times.len() {
            let op = target.samples.opacity[idx];
            if op >= 0.05
                && intersection(view.visible_box_at(target, idx), view.frame_rect()).area() > 4.0
            {
                seen.push(idx);
                if op > peak {
                    peak = op;
                }
            }
        }
        if seen.len() < 2 || peak < 0.3 {
            continue;
        }

        let mut hiders: HashMap<usize, usize> = HashMap::new();
        let mut missed = false;
        for &idx in &seen {
            let b = intersection(view.visible_box_at(target, idx), view.frame_rect());
            let found = above
                .iter()
                .copied()
                .filter(|c| {
                    if (c.samples.opacity[idx] as f64) < SOLID
                        || c.samples.blur[idx] > 0.5
                        || c.samples.turn[idx].abs() > 0.01
                        || crate::programs::see_through(view, c, idx)
                    {
                        return false;
                    }
                    let edge = view.visible_box_at(c, idx);
                    let inset = 0.3 * c.radius + 0.5;
                    b.x0 >= edge.x0 + inset - 1.0
                        && b.y0 >= edge.y0 + inset - 1.0
                        && b.x1 <= edge.x1 - inset + 1.0
                        && b.y1 <= edge.y1 - inset + 1.0
                })
                .max_by_key(|c| c.z);
            if let Some(c) = found {
                *hiders.entry(c.z).or_insert(0) += 1;
            } else {
                missed = true;
                break;
            }
        }
        if missed || hiders.is_empty() {
            continue;
        }
        let top_z = *hiders.keys().max().unwrap();
        let top = &view.items[top_z];
        let from = view.times[seen[0]];
        let to = view.times[*seen.last().unwrap()];
        let is_overlay = matches!(
            target.kind,
            LayerType::Rectangle | LayerType::Ellipse | LayerType::Path | LayerType::Star
        ) && view.covers_frame(target)
            && (target.blend_mode != "normal"
                || target.paint_alpha.unwrap_or(1.0) < SOLID
                || (view
                    .tweens_of(&target.id)
                    .iter()
                    .any(|tw| tw.keys.iter().any(|k| k == "opacity"))
                    && seen.len() as f64 / view.fps <= 2.0));
        findings.push(
            Finding::new(
                "covered_layer",
                Severity::Warn,
                format!(
                    "{} never shows: {} is drawn over it and opaque for all of its time on screen ({}s to {}s).",
                    ctx.format_item_name(Some(&target.name)),
                    ctx.format_item_name(Some(&top.name)),
                    sec(from),
                    sec(to)
                ),
            )
            .with_item(&target.id)
            .with_other(&top.id)
            .with_span(sec(from), sec(to))
            .with_bbox(round_box(box_at(target, seen[0])))
            .with_measured(
                format!("{}s on screen, all of it covered", sec(seen.len() as f64 / view.fps)),
                "seen at some time",
            )
            .with_fix(FixSpec::Reorder {
                item_id: target.id.clone(),
                above_id: top.id.clone(),
                auto: is_overlay,
            }),
        );
    }
    findings
}

/// `type_covered`: type behind a cut-out subject covered >40% for >50% of its visible time.
pub fn type_covered(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let cutouts: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|i| i.cutout_of.is_some() && !i.is_mask && i.samples.subject.is_some())
        .collect();
    if cutouts.is_empty() {
        return Vec::new();
    }
    let mut findings = Vec::new();
    for text in view.reading_texts() {
        for &cut in &cutouts {
            let Some(clip_id) = &cut.cutout_of else {
                continue;
            };
            let Some(clip) = view.item_by_id(clip_id) else {
                continue;
            };
            if !(clip.z < text.z && text.z < cut.z) {
                continue;
            }
            let subj = cut.samples.subject.as_ref().unwrap();
            let mut shown = 0usize;
            let mut covered = 0usize;
            let mut first_idx = None;
            for idx in 0..view.times.len() {
                if text.samples.opacity[idx] < 0.5 || cut.samples.opacity[idx] < 0.5 {
                    continue;
                }
                let tb = box_at(text, idx);
                let ta = tb.area();
                if ta <= 0.0 {
                    continue;
                }
                shown += 1;
                let sb = Rect::new(
                    subj.x0[idx] as f64,
                    subj.y0[idx] as f64,
                    subj.x1[idx] as f64,
                    subj.y1[idx] as f64,
                );
                if overlap_area(tb, sb) / ta > 0.4 {
                    covered += 1;
                    if first_idx.is_none() {
                        first_idx = Some(idx);
                    }
                }
            }
            if shown > 0 && (covered as f64 / shown as f64) > 0.5 {
                let idx = first_idx.unwrap_or(0);
                findings.push(
                    Finding::new(
                        "type_covered",
                        Severity::Warn,
                        format!(
                            "{} stands behind cut-out {} and is over 40% inside the subject for {}% of the time it shows.",
                            ctx.format_item_name(Some(&text.name)),
                            ctx.format_item_name(Some(&cut.name)),
                            ((covered as f64 / shown as f64) * 100.0).round() as i32
                        ),
                    )
                    .with_item(&text.id)
                    .with_other(&cut.id)
                    .with_time(sec(view.times[idx]))
                    .with_measured(
                        format!("{}% of time >40% covered", ((covered as f64 / shown as f64) * 100.0).round() as i32),
                        "at most 40% inside the subject box",
                    )
                    .with_fix(FixSpec::Reorder {
                        item_id: text.id.clone(),
                        above_id: cut.id.clone(),
                        auto: false,
                    }),
                );
            }
        }
    }
    findings
}

/// `cut_off_at_rest`: a picture, clip, or device (8% to 70% of frame) at rest sits cramped or cut off at frame edge.
pub fn cut_off_at_rest(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let (safe, _) = safe_rect(view);
    let diag = view.width.hypot(view.height);
    let lag = (0.25 * view.fps).round().max(1.0) as usize;
    let mut findings = Vec::new();

    // Collect visually prominent picture layers (>= 8% frame coverage).
    let mut media_map: HashMap<&str, Vec<&ViewItem>> = HashMap::new();
    for item in &view.items {
        if matches!(item.kind, LayerType::Video | LayerType::Image) && !item.is_mask {
            for anc in view.chain_of(item) {
                media_map.entry(anc.id.as_str()).or_default().push(item);
            }
        }
    }
    let picture_shown = |item: &ViewItem, idx: usize| -> bool {
        if item.samples.opacity[idx] < 0.3 {
            return false;
        }
        match media_map.get(item.id.as_str()) {
            Some(list) => list.iter().any(|m| m.samples.opacity[idx] >= 0.3),
            None => true,
        }
    };
    let usual_share = |item: &ViewItem| -> f64 {
        let mut shares: Vec<f64> = Vec::new();
        for idx in 0..view.times.len() {
            if picture_shown(item, idx) {
                shares.push(view.frame_share(view.visible_box_at(item, idx)));
            }
        }
        if shares.is_empty() {
            return 0.0;
        }
        shares.sort_by(|a, b| a.total_cmp(b));
        shares[shares.len() / 2]
    };
    let candidates: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|item| {
            media_map.contains_key(item.id.as_str())
                && !item.is_mask
                && !view.covers_frame(item)
                && matches!(
                    item.kind,
                    LayerType::Group | LayerType::Video | LayerType::Image
                )
        })
        .filter(|item| {
            let share = usual_share(item);
            (0.08..0.70).contains(&share)
        })
        .collect();
    let cand_ids: HashSet<&str> = candidates.iter().map(|i| i.id.as_str()).collect();
    let important: Vec<&ViewItem> = candidates
        .into_iter()
        .filter(|item| {
            !view
                .chain_of(item)
                .into_iter()
                .skip(1)
                .any(|parent| cand_ids.contains(parent.id.as_str()))
        })
        .collect();

    for item in important {
        let problem_at = |idx: usize| -> Option<(f64, &'static str, f64, f64, Rect)> {
            if !picture_shown(item, idx)
                || !at_full_opacity(item, idx)
                || covered_at(view, item, idx)
            {
                return None;
            }
            let b = view.visible_box_at(item, idx);
            let whole = b.area();
            if whole <= 0.0 {
                return None;
            }
            let cut = 1.0 - intersection(b, view.frame_rect()).area() / whole;
            if cut > 0.3 {
                return None;
            }
            let a = idx.saturating_sub(lag);
            let c = (idx + lag).min(view.times.len().saturating_sub(1));
            if a != c {
                let one = view.visible_box_at(item, a);
                let two = view.visible_box_at(item, c);
                let moved = (one.x0 - two.x0)
                    .abs()
                    .max((one.y0 - two.y0).abs())
                    .max((one.x1 - two.x1).abs())
                    .max((one.y1 - two.y1).abs());
                if (moved * view.fps) / (c - a) as f64 > 0.01 * diag {
                    return None;
                }
            }
            let sides = [
                ("left", b.x0, safe.x0),
                ("top", b.y0, safe.y0),
                ("right", view.width - b.x1, view.width - safe.x1),
                ("bottom", view.height - b.y1, view.height - safe.y1),
            ];
            let (side, gap, margin) = sides
                .into_iter()
                .min_by(|x, y| (x.1 / x.2.max(1.0)).total_cmp(&(y.1 / y.2.max(1.0))))
                .unwrap();
            if gap >= margin - 0.5 || gap.abs() <= 0.5 {
                return None;
            }
            Some((cut, side, gap, margin, b))
        };

        let spans: Vec<SampleRun> = runs(view.times.len(), |i| problem_at(i).is_some())
            .into_iter()
            .filter(|r| r.length as f64 / view.fps >= 1.0)
            .collect();
        let Some(run) = longest_run(&spans) else {
            continue;
        };
        let Some((cut, side, gap, margin, b)) = problem_at(run.from) else {
            continue;
        };
        let measured = if cut > 0.005 {
            format!("{}% cut off at the {side}", (cut * 100.0).round() as i32)
        } else {
            format!("{}px from the {side} edge", gap.round() as i32)
        };
        let dx = if b.x0 < safe.x0 {
            (safe.x0 - b.x0).ceil()
        } else if b.x1 > safe.x1 {
            (safe.x1 - b.x1).floor()
        } else {
            0.0
        };
        let dy = if b.y0 < safe.y0 {
            (safe.y0 - b.y0).ceil()
        } else if b.y1 > safe.y1 {
            (safe.y1 - b.y1).floor()
        } else {
            0.0
        };
        findings.push(
            Finding::new(
                "cut_off_at_rest",
                Severity::Warn,
                format!(
                    "{} sits {measured} for {}s while it is still: it looks cut off or cramped against the frame.",
                    ctx.format_item_name(Some(&item.name)),
                    sec(run.length as f64 / view.fps)
                ),
            )
            .with_item(&item.id)
            .with_span(sec(view.times[run.from]), sec(view.times[run.to]))
            .with_bbox(round_box(b))
            .with_measured(
                measured,
                format!("inside the {}px margin, or clearly bleeding off", margin.round() as i32),
            )
            .with_fix(FixSpec::Move {
                item_id: item.id.clone(),
                dx,
                dy,
                auto: true,
                why: Some("move inside safe area".to_string()),
            }),
        );
    }
    findings
}

// How close to symmetric counts as meant: within 3% of the frame's width and a tenth of the
// thing's own width. Pictures within 6% of one size are a set, and a set's tiles are at least 4%
// of the frame's shorter side each way.
const NEAR: f64 = 0.03;
const NEAR_OWN: f64 = 0.1;
const SAME: f64 = 0.06;
const TILE_MIN: f64 = 0.04;
const LOPSIDED_MOST: usize = 6;

/// Rounds to the nearest integer with halves rounded toward +infinity.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// One judged item at a sample: its seen box, its allowance in pixels and its place.
struct Piece<'a> {
    item: &'a ViewItem,
    order: usize,
    rect: Rect,
    allow: f64,
    w: f64,
    h: f64,
    cx: f64,
    cy: f64,
}

/// The item's seen box when it is judged for symmetry: fully shown, upright, wholly in the frame
/// and in the same place a sample before and after.
fn still_box(view: &CheckView, item: &ViewItem, idx: usize) -> Option<Rect> {
    if !at_full_opacity(item, idx) || (item.samples.turn[idx] as f64).abs() > 0.01 {
        return None;
    }
    let rect = view.visible_box_at(item, idx);
    let (w, h) = (rect.x1 - rect.x0, rect.y1 - rect.y0);
    if w.is_nan() || h.is_nan() || w <= 1.0 || h <= 1.0 {
        return None;
    }
    if rect.x0 < -0.5 || rect.y0 < -0.5 || rect.x1 > view.width + 0.5 || rect.y1 > view.height + 0.5
    {
        return None;
    }
    let before = idx.checked_sub(1);
    let after = (idx + 1 < view.times.len()).then_some(idx + 1);
    for other in [before, after].into_iter().flatten() {
        let next = view.visible_box_at(item, other);
        if (next.x0 - rect.x0).abs() > 0.25
            || (next.x1 - rect.x1).abs() > 0.25
            || (next.y0 - rect.y0).abs() > 0.25
            || (next.y1 - rect.y1).abs() > 0.25
        {
            return None;
        }
    }
    Some(rect)
}

/// Pictures of one size side by side: sets of two or more, each left to right.
fn picture_rows<'p, 'a>(view: &CheckView, pictures: &[&'p Piece<'a>]) -> Vec<Vec<&'p Piece<'a>>> {
    let mut sorted = pictures.to_vec();
    sorted.sort_by(|a, b| {
        a.rect
            .x0
            .partial_cmp(&b.rect.x0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.order.cmp(&b.order))
    });
    let mut used: HashSet<&str> = HashSet::new();
    let mut rows = Vec::new();
    for &first in &sorted {
        if used.contains(first.item.id.as_str()) {
            continue;
        }
        let mut row = vec![first];
        for &next in &sorted {
            if std::ptr::eq(next, first)
                || used.contains(next.item.id.as_str())
                || row.iter().any(|piece| std::ptr::eq(*piece, next))
            {
                continue;
            }
            let alike = (next.w - first.w).abs() <= SAME * next.w.max(first.w)
                && (next.h - first.h).abs() <= SAME * next.h.max(first.h);
            let last = row[row.len() - 1];
            if alike
                && (next.cy - first.cy).abs() <= NEAR * view.height
                && next.rect.x0 >= last.rect.x1 - 0.5
            {
                row.push(next);
            }
        }
        if row.len() < 2 {
            continue;
        }
        for piece in &row {
            used.insert(piece.item.id.as_str());
        }
        rows.push(row);
    }
    rows
}

/// The findings of one scene, one for each thing that is off (by key), at most `LOPSIDED_MOST`.
#[derive(Default)]
struct Lopsided {
    keys: HashSet<String>,
    findings: Vec<Finding>,
}

impl Lopsided {
    fn full(&self) -> bool {
        self.findings.len() >= LOPSIDED_MOST
    }

    fn add(&mut self, key: String, piece: &Piece<'_>, at: f64, finding: Finding) {
        if self.full() || !self.keys.insert(key) {
            return;
        }
        self.findings.push(
            finding
                .with_item(&piece.item.id)
                .with_time(at)
                .with_bbox(round_box(piece.rect)),
        );
    }
}

fn side(value: f64) -> &'static str {
    if value > 0.0 { "right" } else { "left" }
}

fn whole_px(value: f64) -> i64 {
    js_round(value.abs()) as i64
}

fn path_placed(view: &CheckView, item: &ViewItem) -> bool {
    view.tweens_of(&item.id)
        .iter()
        .any(|tw| tw.kind == "custom" && tw.keys.iter().any(|k| k == "x" || k == "y"))
}

fn move_fix(item: &ViewItem, dx: f64, dy: f64, auto: bool, why: Option<String>) -> FixSpec {
    FixSpec::Move {
        item_id: item.id.clone(),
        dx,
        dy,
        auto,
        why,
    }
}

fn judge_row(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    row: &[&Piece<'_>],
    at: f64,
    found: &mut Lopsided,
) {
    let name = |piece: &Piece<'_>| ctx.format_item_name(Some(&piece.item.name));
    let allow = 2.0 * view.scale_of();
    let near = NEAR * view.width;
    let ids: Vec<String> = row.iter().map(|piece| piece.item.id.clone()).collect();
    let names = row
        .iter()
        .map(|piece| name(piece))
        .collect::<Vec<_>>()
        .join(", ");
    let scene = &view.scene_name;
    let mut tops: Vec<f64> = row.iter().map(|piece| piece.rect.y0).collect();
    tops.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let level = if row.len() == 2 {
        row[0].rect.y0
    } else {
        tops[tops.len() / 2]
    };
    for piece in row {
        let off = piece.rect.y0 - level;
        if off.abs() <= allow {
            continue;
        }
        let word = if off > 0.0 { "lower" } else { "higher" };
        let finding = Finding::new(
            "lopsided",
            Severity::Warn,
            format!(
                "{} sits {}px {word} than the rest of its row ({names}) at {at}s in \"{scene}\".",
                name(piece),
                whole_px(off)
            ),
        )
        .with_items(ids.clone())
        .with_measured(
            format!("{}px {word}", whole_px(off)),
            format!("level within {}px", js_round(allow) as i64),
        )
        .with_fix(move_fix(
            piece.item,
            0.0,
            js_round(-off),
            !path_placed(view, piece.item),
            Some("put level with its row".to_string()),
        ));
        found.add(format!("level:{}", piece.item.id), piece, at, finding);
    }

    let pick = |better: fn(&Piece<'_>, &Piece<'_>) -> bool| {
        row.iter()
            .copied()
            .reduce(|a, b| if better(b, a) { b } else { a })
            .unwrap()
    };
    let (widest, narrowest) = (pick(|b, a| b.w > a.w), pick(|b, a| b.w < a.w));
    let (tallest, shortest) = (pick(|b, a| b.h > a.h), pick(|b, a| b.h < a.h));
    let (big, small, by, word) = if widest.w - narrowest.w >= tallest.h - shortest.h {
        (widest, narrowest, widest.w - narrowest.w, "wider")
    } else {
        (tallest, shortest, tallest.h - shortest.h, "taller")
    };
    if by > allow {
        let finding = Finding::new(
            "lopsided",
            Severity::Warn,
            format!(
                "{} is {}px {word} than {} beside it at {at}s in \"{scene}\".",
                name(big),
                whole_px(by),
                name(small)
            ),
        )
        .with_items(ids.clone())
        .with_other(&small.item.id)
        .with_measured(
            format!("{}px {word}", whole_px(by)),
            format!("one size within {}px", js_round(allow) as i64),
        )
        .with_fix(FixSpec::hint(
            "Give the pictures in the row one width and height, or make one clearly larger.",
        ));
        found.add(format!("size:{}", ids.join(",")), big, at, finding);
    }

    let gaps: Vec<f64> = row
        .windows(2)
        .map(|pair| pair[1].rect.x0 - pair[0].rect.x1)
        .collect();
    let widest_gap = gaps.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let narrowest_gap = gaps.iter().copied().fold(f64::INFINITY, f64::min);
    if gaps.len() >= 2 && widest_gap - narrowest_gap > allow {
        let listed = gaps
            .iter()
            .map(|gap| (js_round(*gap) as i64).to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let fix = if gaps.len() == 2 {
            move_fix(
                row[1].item,
                js_round((gaps[1] - gaps[0]) / 2.0),
                0.0,
                !path_placed(view, row[1].item),
                Some("evened the gaps".to_string()),
            )
        } else {
            FixSpec::hint(
                "Keep the first and last where they are and space the ones between evenly.",
            )
        };
        let finding = Finding::new(
            "lopsided",
            Severity::Warn,
            format!("The gaps in the row {names} are {listed}px at {at}s in \"{scene}\"."),
        )
        .with_items(ids.clone())
        .with_measured(
            format!("gaps of {listed}px"),
            format!("even gaps within {}px", js_round(allow) as i64),
        )
        .with_fix(fix);
        found.add(format!("gaps:{}", ids.join(",")), row[1], at, finding);
    }

    let (first, last) = (row[0], row[row.len() - 1]);
    let off = (first.rect.x0 + last.rect.x1) / 2.0 - view.width / 2.0;
    if off.abs() > allow && off.abs() <= near {
        let finding = Finding::new(
            "lopsided",
            Severity::Warn,
            format!(
                "The row {names} sits {}px {} of the frame's center at {at}s in \"{scene}\": its side margins are {} and {}px.",
                whole_px(off),
                side(off),
                js_round(first.rect.x0) as i64,
                js_round(view.width - last.rect.x1) as i64
            ),
        )
        .with_items(ids.clone())
        .with_measured(
            format!("{}px {} of center", whole_px(off), side(off)),
            format!(
                "centered within {}px, or over {}px off",
                js_round(allow) as i64,
                js_round(near) as i64
            ),
        )
        .with_fix(FixSpec::Group {
            changes: row
                .iter()
                .map(|piece| move_fix(piece.item, js_round(-off), 0.0, false, None))
                .collect(),
            auto: !row.iter().any(|piece| path_placed(view, piece.item)),
            push: false,
            why: Some("centered the row".to_string()),
        });
        found.add(format!("row:{}", ids.join(",")), first, at, finding);
    }
}

/// `lopsided`: at a still moment, what is almost centered, level, the same size or evenly spaced
/// is exactly so. Left and right only. Left-aligned text is not judged against a center line, and
/// a text's allowance grows with its size.
pub fn lopsided(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let pieces: Vec<&ViewItem> = view
        .primary_items()
        .into_iter()
        .filter(|item| !view.is_helper_layer(item))
        .collect();
    if pieces.is_empty() {
        return Vec::new();
    }
    let name = |piece: &Piece<'_>| ctx.format_item_name(Some(&piece.item.name));
    let has_text = |item: &ViewItem| item.text.as_deref().is_some_and(|text| !text.is_empty());
    let scale = view.scale_of();
    let near = NEAR * view.width;
    let middle = view.width / 2.0;
    let tile = TILE_MIN * view.width.min(view.height);
    let scene = &view.scene_name;
    let mut found = Lopsided::default();
    let step = (view.fps * 0.5).round().max(1.0) as usize;
    let mut idx = 0;
    while idx < view.times.len() && !found.full() {
        let still: Vec<Piece<'_>> = pieces
            .iter()
            .enumerate()
            .filter_map(|(order, &item)| {
                let rect = still_box(view, item, idx)?;
                let type_allow = if has_text(item) {
                    0.05 * item.font_size.unwrap_or(0.0) * item.samples.scale[idx] as f64
                } else {
                    0.0
                };
                Some(Piece {
                    item,
                    order,
                    rect,
                    allow: (2.0 * scale).max(type_allow),
                    w: rect.x1 - rect.x0,
                    h: rect.y1 - rect.y0,
                    cx: (rect.x0 + rect.x1) / 2.0,
                    cy: (rect.y0 + rect.y1) / 2.0,
                })
            })
            .collect();
        if still.is_empty() {
            idx += step;
            continue;
        }
        let at = sec(view.times[idx]);
        let tiles: Vec<&Piece<'_>> = still
            .iter()
            .filter(|piece| {
                matches!(piece.item.kind, LayerType::Image | LayerType::Video)
                    && piece.w.min(piece.h) >= tile
            })
            .collect();
        let rows = picture_rows(view, &tiles);
        let in_row: HashSet<&str> = rows
            .iter()
            .flatten()
            .map(|piece| piece.item.id.as_str())
            .collect();
        for row in &rows {
            judge_row(view, ctx, row, at, &mut found);
        }
        let mut column_texts: Vec<&Piece<'_>> = Vec::new();
        for piece in &still {
            let text = has_text(piece.item);
            if in_row.contains(piece.item.id.as_str())
                || (text && piece.item.text_align.as_deref() != Some("center"))
            {
                continue;
            }
            let off = piece.cx - middle;
            let reach = near.min(NEAR_OWN * piece.w);
            if off.abs() > reach {
                if text {
                    column_texts.push(piece);
                }
                continue;
            }
            // Words that rested on the center line and drift off it slowly were meant to.
            let rested = |earlier: usize| {
                still_box(view, piece.item, earlier)
                    .is_some_and(|rect| ((rect.x0 + rect.x1) / 2.0 - middle).abs() <= piece.allow)
            };
            if off.abs() <= piece.allow || (0..idx).any(rested) {
                continue;
            }
            let finding = Finding::new(
                "lopsided",
                Severity::Warn,
                format!(
                    "{} is {}px {} of the frame's center at {at}s in \"{scene}\": almost centered reads as a mistake.",
                    name(piece),
                    whole_px(off),
                    side(off)
                ),
            )
            .with_measured(
                format!("{}px {} of center", whole_px(off), side(off)),
                format!(
                    "centered within {}px, or over {}px off",
                    js_round(piece.allow) as i64,
                    js_round(reach) as i64
                ),
            )
            .with_fix(move_fix(
                piece.item,
                js_round(-off),
                0.0,
                !path_placed(view, piece.item),
                Some("centered in the frame".to_string()),
            ));
            found.add(format!("center:{}", piece.item.id), piece, at, finding);
        }
        // Centered texts stacked off to one side share one center line too.
        for (a, &first) in column_texts.iter().enumerate() {
            for &second in &column_texts[a + 1..] {
                let shared = first.rect.x1.min(second.rect.x1) - first.rect.x0.max(second.rect.x0);
                let off = second.cx - first.cx;
                let allow = first.allow.max(second.allow);
                if shared < 0.5 * first.w.min(second.w)
                    || off.abs() <= allow
                    || off.abs() > near.min(NEAR_OWN * first.w.min(second.w))
                {
                    continue;
                }
                let (anchor, mover) = if first.h >= second.h {
                    (first, second)
                } else {
                    (second, first)
                };
                let shift = anchor.cx - mover.cx;
                let finding = Finding::new(
                    "lopsided",
                    Severity::Warn,
                    format!(
                        "{} is centered {}px {} of {} above or below it at {at}s in \"{scene}\".",
                        name(mover),
                        whole_px(shift),
                        side(-shift),
                        name(anchor)
                    ),
                )
                .with_other(&anchor.item.id)
                .with_measured(
                    format!(
                        "{}px {} of {}'s center",
                        whole_px(shift),
                        side(-shift),
                        name(anchor)
                    ),
                    format!("one center line within {}px", js_round(allow) as i64),
                )
                .with_fix(move_fix(
                    mover.item,
                    js_round(shift),
                    0.0,
                    !path_placed(view, mover.item),
                    Some(format!("centered on {}", name(anchor))),
                ));
                found.add(
                    format!("stack:{},{}", first.item.id, second.item.id),
                    mover,
                    at,
                    finding,
                );
            }
        }
        idx += step;
    }
    found.findings
}

#[derive(Clone, Copy)]
struct SequentialTextEntry<'a> {
    item: &'a ViewItem,
    start: f64,
    end: f64,
    x0: f64,
    y0: f64,
    cx: f64,
    x1: f64,
    align: &'a str,
}

fn same_stamp_position(a: &SequentialTextEntry<'_>, b: &SequentialTextEntry<'_>) -> bool {
    const TOL: f64 = 70.0;
    if (a.y0 - b.y0).abs() > TOL {
        return false;
    }
    if a.align == "center" && b.align == "center" {
        (a.cx - b.cx).abs() <= TOL
    } else if a.align == "right" && b.align == "right" {
        (a.x1 - b.x1).abs() <= TOL
    } else {
        (a.x0 - b.x0).abs() <= TOL
    }
}

fn is_marked_subtitle(item: &ViewItem, speech_timed: &HashSet<String>) -> bool {
    if speech_timed.contains(&item.id) {
        return true;
    }
    if matches!(item.role.as_deref(), Some("caption" | "subtitles")) {
        return true;
    }
    let lower = item.name.to_ascii_lowercase();
    lower.contains("caption") || lower.contains("subtitle")
}

/// `monotone_caption_layout`: blocks 4+ consecutive sequential text titles/callouts
/// stamped at the same static corner or band position (within 70px in X and Y).
pub fn monotone_caption_layout(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let speech_timed = view.speech_timed();
    let mut raw_entries: Vec<(SequentialTextEntry<'_>, bool, bool)> = Vec::new();

    for item in &view.items {
        if item.kind != LayerType::Text || item.is_mask || view.is_helper_layer(item) {
            continue;
        }
        let Some(text) = item.text.as_deref() else {
            continue;
        };
        if text.trim().is_empty() {
            continue;
        }
        let mut first_vis: Option<usize> = None;
        let mut last_vis = 0usize;
        let mut peak_op = 0.0_f32;
        let mut full_idxs: Vec<usize> = Vec::new();
        for (i, &op) in item
            .samples
            .opacity
            .iter()
            .enumerate()
            .take(view.times.len())
        {
            if op > 0.3 {
                if first_vis.is_none() {
                    first_vis = Some(i);
                }
                last_vis = i;
                if op > peak_op {
                    peak_op = op;
                }
                if op >= 0.8 {
                    full_idxs.push(i);
                }
            }
        }
        let Some(first_idx) = first_vis else {
            continue;
        };
        let visible_dur = (last_vis - first_idx + 1) as f64 / view.fps.max(1.0);
        if visible_dur <= 0.0 {
            continue;
        }
        let rep_idx = if !full_idxs.is_empty() {
            full_idxs[full_idxs.len() / 2]
        } else {
            (first_idx..=last_vis)
                .find(|&i| item.samples.opacity[i] >= peak_op - 1e-4)
                .unwrap_or(first_idx)
        };
        let b = box_at(item, rep_idx);
        let marked_sub = is_marked_subtitle(item, &speech_timed);
        let word_count = text.split_whitespace().count();
        let short_timed = visible_dur <= 6.0 && word_count <= 14;
        raw_entries.push((
            SequentialTextEntry {
                item,
                start: view.times[first_idx],
                end: view.times[last_vis],
                x0: b.x0,
                y0: b.y0,
                cx: (b.x0 + b.x1) * 0.5,
                x1: b.x1,
                align: item.text_align.as_deref().unwrap_or("left"),
            },
            marked_sub,
            short_timed,
        ));
    }

    let marked_short_count = raw_entries
        .iter()
        .filter(|(_, marked, short)| *marked && *short)
        .count();
    let ignore_marked_subtitles = marked_short_count >= 10 || speech_timed.len() >= 10;

    // The numbers of a count are one title, its last one.
    let counts = crate::counting::Counts::of(view);
    let mut entries: Vec<SequentialTextEntry<'_>> = raw_entries
        .into_iter()
        .filter(|(_, marked, _)| !(ignore_marked_subtitles && *marked))
        .filter(|(entry, _, _)| !counts.runs_past(entry.item, None))
        .map(|(entry, _, _)| entry)
        .collect();

    if entries.len() < 4 {
        return Vec::new();
    }
    entries.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.item.z.cmp(&b.item.z)));

    // Group texts appearing within 0.3s into one simultaneous beat so stacked lines
    // on a single title card do not count as consecutive captions.
    let mut beats: Vec<Vec<SequentialTextEntry<'_>>> = Vec::new();
    for entry in entries {
        if let Some(last_beat) = beats.last_mut()
            && (entry.start - last_beat[0].start).abs() < 0.3
        {
            last_beat.push(entry);
        } else {
            beats.push(vec![entry]);
        }
    }

    if beats.len() < 4 {
        return Vec::new();
    }

    // Track consecutive beat runs where each step sits within 70px of both the previous
    // entry and the run's anchor position.
    let mut active_runs: Vec<Vec<SequentialTextEntry<'_>>> = Vec::new();
    let mut best_run: Vec<SequentialTextEntry<'_>> = Vec::new();

    for beat in beats {
        let mut next_runs: Vec<Vec<SequentialTextEntry<'_>>> = Vec::new();
        for entry in beat {
            let mut best_prev: Option<&Vec<SequentialTextEntry<'_>>> = None;
            for run in &active_runs {
                let anchor = &run[0];
                let prev = run.last().unwrap();
                if (entry.start - prev.start) >= 0.3
                    && same_stamp_position(prev, &entry)
                    && same_stamp_position(anchor, &entry)
                    && best_prev.is_none_or(|cur| run.len() > cur.len())
                {
                    best_prev = Some(run);
                }
            }
            let mut extended = match best_prev {
                Some(run) => run.clone(),
                None => Vec::new(),
            };
            extended.push(entry);
            if extended.len() > best_run.len() {
                best_run = extended.clone();
            }
            next_runs.push(extended);
        }
        active_runs = next_runs;
    }

    if best_run.len() < 4 {
        return Vec::new();
    }

    let n = best_run.len();
    let avg_x = best_run.iter().map(|e| e.x0).sum::<f64>() / n as f64;
    let avg_y = best_run.iter().map(|e| e.y0).sum::<f64>() / n as f64;
    let item_ids: Vec<String> = best_run.iter().map(|e| e.item.id.clone()).collect();
    let start = sec(best_run[0].start);
    let end = sec(best_run.last().unwrap().end);

    vec![
        Finding::new(
            "monotone_caption_layout",
            Severity::Error,
            format!(
                "{n} consecutive text titles are stamped at the same position ({avg_x:.0}, {avg_y:.0}) in \"{}\".",
                view.scene_name
            ),
        )
        .with_item(item_ids[0].clone())
        .with_items(item_ids)
        .with_span(start, end)
        .with_measured(
            format!("{n} consecutive text titles at ({avg_x:.0}, {avg_y:.0})"),
            "< 4 consecutive text titles at the same stamp position",
        )
        .with_fix(FixSpec::hint(format!(
            "Repetitive caption treadmill: {n} consecutive text titles are stamped at the same position ({avg_x:.0}, {avg_y:.0}). Put each line where its subject is, change how large it is with what it says, and leave shots without words."
        ))),
    ]
}
