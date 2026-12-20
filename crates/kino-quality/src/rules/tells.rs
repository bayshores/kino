//! AI tells, template clichés, and hand-drawn quality rules (17 rules).
//!
//! Ported from `engine/quality/rules/tells.js`, `aiTells.js`, and `drawn.js`.

use std::collections::{HashMap, HashSet};

use crate::check_view::{CheckView, ViewItem, area, box_at, intersection, longest_run, runs};
use crate::types::{CheckContext, Finding, FixSpec, Rect, SampleRun, Severity, quote_text};

const STOCK_PHRASES: &[&str] = &[
    "the future of",
    "reimagine",
    "elevate your",
    "unlock the power",
    "game changer",
    "game-changer",
    "built for the future",
    "next generation",
    "next-generation",
    "seamlessly",
    "revolutionize",
    "transform the way",
    "empower your",
    "supercharge",
    "unleash",
    "experience the difference",
    "take it to the next level",
    "designed for you",
    "made simple",
    "where innovation meets",
];

fn normalize_words(s: &str) -> Vec<String> {
    s.to_ascii_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 3)
        .map(String::from)
        .collect()
}

fn has_emoji(s: &str) -> bool {
    s.chars().any(|c| {
        let u = c as u32;
        (0x1F300..=0x1FAFF).contains(&u) || (0x2600..=0x27BF).contains(&u)
    })
}

fn run_times(view: &CheckView, r: SampleRun) -> (f64, f64, f64) {
    let start = view.times.get(r.from).copied().unwrap_or(0.0);
    let end = view.times.get(r.to).copied().unwrap_or(start);
    let dur = (r.length as f64) / view.fps.max(1.0);
    (start, end, dur)
}

fn item_span(view: &CheckView, item: &ViewItem) -> (f64, f64) {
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

/// `own_words`: on-screen words should come from the saved sources (when any exist).
pub fn check_own_words(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let Some(sources) = view.sources.as_ref() else {
        return Vec::new();
    };
    if sources.is_empty() {
        return Vec::new();
    }
    let mut source_words: HashSet<String> = HashSet::new();
    for src in sources {
        source_words.extend(normalize_words(&src.name));
        source_words.extend(normalize_words(&src.text));
    }
    if source_words.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    for item in view.reading_texts() {
        if matches!(item.role.as_deref(), Some("logo" | "cta")) {
            continue;
        }
        let Some(txt) = item.text.as_deref() else {
            continue;
        };
        let words = normalize_words(txt);
        if words.len() < 4 {
            continue;
        }
        let hits = words.iter().filter(|w| source_words.contains(*w)).count();
        if hits == 0 {
            let (start, _) = item_span(view, item);
            out.push(
                Finding::new(
                    "own_words",
                    Severity::Warn,
                    format!(
                        "{} (\"{}\") shares no content words with the project's saved sources.",
                        ctx.format_item_name(Some(&item.name)),
                        quote_text(txt)
                    ),
                )
                .with_item(item.id.clone())
                .with_time(start)
                .with_fix(FixSpec::hint(
                    "Draw on-screen copy from the user's saved sources.",
                )),
            );
        }
    }
    out
}

/// `stock_copy`: no stock promo phrases, three-beat slogans ("Fast. Simple. Powerful."), or emoji.
pub fn check_stock_copy(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for item in view.reading_texts() {
        let Some(txt) = item.text.as_deref() else {
            continue;
        };
        let lower = txt.to_ascii_lowercase();
        let matched_phrase = STOCK_PHRASES.iter().find(|&&p| lower.contains(p)).copied();
        let three_beat = {
            let parts: Vec<&str> = txt
                .split('.')
                .map(|p| p.trim())
                .filter(|p| !p.is_empty())
                .collect();
            parts.len() == 3 && parts.iter().all(|p| p.split_whitespace().count() <= 2)
        };
        let emoji = has_emoji(txt);
        if matched_phrase.is_some() || three_beat || emoji {
            let reason = if let Some(p) = matched_phrase {
                format!("contains stock phrase \"{p}\"")
            } else if emoji {
                "contains emoji".to_string()
            } else {
                "uses a three-beat cliche slogan".to_string()
            };
            let (start, _) = item_span(view, item);
            out.push(
                Finding::new(
                    "stock_copy",
                    Severity::Warn,
                    format!(
                        "{} (\"{}\") {}.",
                        ctx.format_item_name(Some(&item.name)),
                        quote_text(txt),
                        reason
                    ),
                )
                .with_item(item.id.clone())
                .with_time(start)
                .with_fix(FixSpec::hint(
                    "Replace generic promo phrasing with concrete copy.",
                )),
            );
        }
    }
    out
}

/// `same_entrance`: 4+ texts do not all enter with the same preset.
pub fn check_same_entrance(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let text_ids: HashSet<&str> = view
        .reading_texts()
        .into_iter()
        .map(|i| i.id.as_str())
        .collect();
    if text_ids.len() < 4 {
        return Vec::new();
    }
    let mut presets: HashMap<String, Vec<String>> = HashMap::new();
    for tw in &view.tweens {
        if !text_ids.contains(tw.item_id.as_str()) {
            continue;
        }
        if let Some(preset) = tw.preset.as_deref() {
            let list = presets.entry(preset.to_string()).or_default();
            if !list.contains(&tw.item_id) {
                list.push(tw.item_id.clone());
            }
        }
    }
    let total_with_preset: usize = presets.values().map(|v| v.len()).sum();
    if total_with_preset < 4 {
        return Vec::new();
    }
    if presets.len() == 1 {
        let (preset, ids) = presets.into_iter().next().unwrap();
        let wanted = ctx
            .style
            .as_ref()
            .map(|s| s.backed.iter().any(|t| t == &preset))
            .unwrap_or(false);
        if !wanted {
            return vec![
                Finding::new(
                    "same_entrance",
                    Severity::Warn,
                    format!(
                        "All {} text layers enter with the same preset \"{}\".",
                        ids.len(),
                        preset
                    ),
                )
                .with_items(ids)
                .with_fix(FixSpec::hint("Vary text entrances by hierarchy role.")),
            ];
        }
    }
    Vec::new()
}

/// `word_by_word`: not every text (3+) revealed word-by-word or letter-by-letter (`rules/tells.js:122-132`).
pub fn check_word_by_word(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let text_ids: HashSet<&str> = view
        .reading_texts()
        .into_iter()
        .map(|it| it.id.as_str())
        .collect();
    if text_ids.len() < 3 {
        return Vec::new();
    }
    let mut by_unit: Vec<String> = Vec::new();
    for m in view.motions() {
        if m.kind != "in" || !text_ids.contains(m.item_id.as_str()) {
            continue;
        }
        let has_unit = m.tween_indices.iter().any(|&ti| {
            let tw = &view.tweens[ti];
            matches!(tw.unit.as_str(), "words" | "letters") && tw.stagger > 0.0
        });
        if has_unit && !by_unit.contains(&m.item_id) {
            by_unit.push(m.item_id);
        }
    }
    if by_unit.len() >= 3 && by_unit.len() >= text_ids.len() {
        return vec![Finding::new(
            "word_by_word",
            Severity::Warn,
            format!(
                "All {} text layers reveal word-by-word or letter-by-letter.",
                by_unit.len()
            ),
        )
        .with_item(by_unit[0].clone())
        .with_items(by_unit)
        .with_fix(FixSpec::hint(
            "Use whole-line or cut reveals for most text; reserve per-word reveals for emphasis.",
        ))];
    }
    Vec::new()
}

/// `soft_cuts`: not a fade or blur at every section change (3+ sections).
pub fn check_soft_cuts(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let secs = view.sections();
    if secs.len() < 3 {
        return Vec::new();
    }
    let boundaries: Vec<f64> = secs.windows(2).map(|w| w[1].start).collect();
    let soft_count = boundaries
        .iter()
        .filter(|&&bt| {
            let has_fade = view.tweens.iter().any(|tw| {
                tw.keys.iter().any(|k| k == "opacity")
                    && tw.start <= bt + 0.15
                    && tw.end >= bt - 0.15
            });
            let has_blur = view
                .effects
                .iter()
                .any(|ef| ef.effect == "blur" && ef.start <= bt + 0.15 && ef.end >= bt - 0.15);
            has_fade || has_blur
        })
        .count();
    if boundaries.len() >= 2 && soft_count == boundaries.len() {
        return vec![Finding::new(
            "soft_cuts",
            Severity::Warn,
            format!(
                "Every section change ({} of {}) uses a fade or blur instead of clean cuts.",
                soft_count,
                boundaries.len()
            ),
        )
        .with_fix(FixSpec::hint(
            "Use hard cuts for most section transitions and save fades for deliberate tone shifts.",
        ))];
    }
    Vec::new()
}

/// `blurred_backdrop`: centered text over blurred full-frame footage on >=3 beats.
pub fn check_blurred_backdrop(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut beats = 0usize;
    let mut first_t = None;
    for txt in view.reading_texts() {
        let (s, e) = item_span(view, txt);
        if e <= s {
            continue;
        }
        let mid_i = view.frame_at((s + e) * 0.5);
        if txt.samples.opacity[mid_i] < 0.25 {
            continue;
        }
        let tb = box_at(txt, mid_i);
        let centered = (tb.center().0 - view.width * 0.5).abs() < view.width * 0.08;
        if !centered {
            continue;
        }
        let over_blurred = view.items.iter().any(|bg| {
            bg.z < txt.z
                && matches!(bg.kind.as_str(), "video" | "image")
                && bg.samples.opacity[mid_i] >= 0.4
                && view.covers_frame(bg)
                && (bg.blur >= 4.0
                    || bg.samples.blur[mid_i] >= 4.0
                    || view.effects.iter().any(|ef| {
                        ef.item_id == bg.id
                            && ef.effect == "blur"
                            && view.times[mid_i] >= ef.start
                            && view.times[mid_i] <= ef.end
                    }))
        });
        if over_blurred {
            beats += 1;
            if first_t.is_none() {
                first_t = Some(view.times[mid_i]);
            }
        }
    }
    if beats >= 3 {
        return vec![
            Finding::new(
                "blurred_backdrop",
                Severity::Warn,
                format!(
                    "Centered text sits over blurred full-frame footage on {} beats.",
                    beats
                ),
            )
            .with_time(first_t.unwrap_or(0.0))
            .with_fix(FixSpec::hint(
                "Keep footage sharp and place text in negative space or vary the composition.",
            )),
        ];
    }
    Vec::new()
}

/// `text_glow`: reading text with a glow (a wide shadow with little offset) (`rules/tells.js:204-211`).
pub fn check_text_glow(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let s = view.scale_of();
    let mut out = Vec::new();
    for item in view.reading_texts() {
        let Some(sh) = item.shadow.as_ref() else {
            continue;
        };
        if sh.blur >= 12.0 * s && sh.x.abs() <= 3.0 * s && sh.y.abs() <= 3.0 * s {
            let (start, _) = item_span(view, item);
            out.push(
                Finding::new(
                    "text_glow",
                    Severity::Warn,
                    format!(
                        "{} glows, a common generated look that also softens the letters.",
                        ctx.format_item_name(Some(&item.name))
                    ),
                )
                .with_item(item.id.clone())
                .with_time(start)
                .with_measured(
                    format!("glow {} px", sh.blur.round() as i32),
                    "no glow on text",
                )
                .with_fix(FixSpec::hint(
                    "Remove glow from text and use crisp contrast or a subtle drop shadow instead.",
                )),
            );
        }
    }
    out
}

/// `stacked_label`: no small label/eyebrow/kicker stacked right above a headline.
pub fn check_stacked_label(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let heads = view.headlines();
    let texts = view.reading_texts();
    let mut out = Vec::new();
    let mut reported: HashSet<String> = HashSet::new();

    for head in &heads {
        let head_size = head.font_size.unwrap_or(48.0);
        let (hs, he) = item_span(view, head);
        for label in &texts {
            if label.id == head.id || reported.contains(&label.id) {
                continue;
            }
            let lbl_size = label.font_size.unwrap_or(24.0);
            if lbl_size >= head_size * 0.65 {
                continue;
            }
            let (ls, le) = item_span(view, label);
            let overlap_t = ls.max(hs);
            let overlap_end = le.min(he);
            if overlap_end - overlap_t < 0.25 {
                continue;
            }
            let mid = (overlap_t + overlap_end) * 0.5;
            let idx = view.frame_at(mid);
            let hb = box_at(head, idx);
            let lb = box_at(label, idx);
            let gap = hb.y0 - lb.y1;
            let horiz_overlap = lb.x0 < hb.x1 && lb.x1 > hb.x0;
            if horiz_overlap && gap >= -4.0 && gap <= head_size * 1.4 {
                reported.insert(label.id.clone());
                // Never auto-delete user copy based only on role; prefer a bounds-clamped vertical move.
                let margin = (view.height * 0.04).round();
                let need_up = (head_size * 1.55 - gap).max(24.0).round();
                let up_dy = -need_up;
                let below_dy = (hb.y1 + (head_size * 0.45).max(20.0) - lb.y0).round();
                let fix = if lb.y0 + up_dy >= margin {
                    FixSpec::Move {
                        item_id: label.id.clone(),
                        dx: 0.0,
                        dy: up_dy,
                        auto: true,
                        why: Some(
                            "separated label above the headline inside the frame".to_string(),
                        ),
                    }
                } else if lb.y1 + below_dy <= view.height - margin {
                    FixSpec::Move {
                        item_id: label.id.clone(),
                        dx: 0.0,
                        dy: below_dy,
                        auto: true,
                        why: Some("moved label below the headline inside the frame".to_string()),
                    }
                } else {
                    FixSpec::hint(
                        "Separate the eyebrow/kicker label spatially from the headline or remove it explicitly if decorative.",
                    )
                };
                out.push(
                    Finding::new(
                        "stacked_label",
                        Severity::Warn,
                        format!(
                            "Small label {} is stacked directly above headline {} at {:.2}s.",
                            ctx.format_item_name(Some(&label.name)),
                            ctx.format_item_name(Some(&head.name)),
                            mid
                        ),
                    )
                    .with_item(label.id.clone())
                    .with_other(head.id.clone())
                    .with_time(mid)
                    .with_fix(fix),
                );
            }
        }
    }
    out
}

/// `fade_only_entrances`: at most 60% of 5+ entrances only fade or blur in (`rules/aiTells.js:57-93`).
pub fn check_fade_only_entrances(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    const MOVE_KEYS: &[&str] = &[
        "x", "y", "scaleX", "scaleY", "rotation", "width", "height", "reveal", "skewX", "skewY",
    ];
    const FADE_ONLY: &[&str] = &["opacity", "blur"];
    const DRAWN: &[&str] = &[
        "text",
        "rectangle",
        "ellipse",
        "path",
        "polygon",
        "star",
        "line",
        "image",
        "video",
        "group",
    ];

    let step = 1.0 / view.fps + 1e-6;
    let first_shown =
        |it: &ViewItem| -> Option<usize> { it.samples.opacity.iter().position(|&v| v > 0.05) };

    let mut list: Vec<(&ViewItem, f64, &'static str)> = Vec::new();
    for item in &view.items {
        if item.is_mask
            || item.perpetual
            || item.scene_background
            || !DRAWN.contains(&item.kind.as_str())
            || crate::check_view::never_shown(item)
            || crate::check_view::max_opacity(item) < 0.3
        {
            continue;
        }
        let Some(first) = first_shown(item) else {
            continue;
        };
        if first == 0 {
            continue;
        }
        let at = view.times[first];
        let covering = |entry: &ViewItem| -> Vec<&crate::types::ViewTween> {
            view.tweens_of(&entry.id)
                .into_iter()
                .filter(|tw| {
                    tw.start <= at + step
                        && tw.end >= at - step
                        && tw.keys.iter().any(|k| k != "visible")
                })
                .collect()
        };
        let own = covering(item);
        let chain = view.chain_of(item);
        let parents = &chain[1..];
        if own.is_empty()
            && parents
                .iter()
                .any(|p| first_shown(p).is_some_and(|pf| (pf as isize - first as isize).abs() <= 1))
        {
            continue;
        }
        let mut tweens = own;
        for p in parents {
            tweens.extend(covering(p));
        }
        let keys: Vec<&str> = tweens
            .iter()
            .flat_map(|tw| tw.keys.iter().map(String::as_str))
            .filter(|&k| k != "visible")
            .collect();
        let by_unit = tweens
            .iter()
            .any(|tw| tw.unit != "layer" && tw.stagger > 0.0);
        let kind = if keys.is_empty() {
            "cut"
        } else if keys.contains(&"blur") {
            "blur"
        } else if by_unit
            || keys.iter().any(|k| MOVE_KEYS.contains(k))
            || !keys.iter().all(|k| FADE_ONLY.contains(k))
        {
            "move"
        } else {
            "fade"
        };
        list.push((item, at, kind));
    }

    if list.len() < 5 {
        return Vec::new();
    }
    let fades: Vec<(&ViewItem, f64, &'static str)> = list
        .iter()
        .copied()
        .filter(|(_, _, k)| *k == "fade" || *k == "blur")
        .collect();
    let share = fades.len() as f64 / list.len() as f64;
    if share > 0.60 {
        return vec![
            Finding::new(
                "fade_only_entrances",
                Severity::Warn,
                format!(
                    "{} of {} entrances ({:.0}%) only fade or blur in (limit 60%).",
                    fades.len(),
                    list.len(),
                    share * 100.0
                ),
            )
            .with_item(fades[0].0.id.clone())
            .with_time(crate::check_view::sec(fades[0].1))
            .with_measured(format!("{:.0}%", share * 100.0), "<= 60%")
            .with_fix(FixSpec::hint(
                "Give key entrances purposeful motion, mask reveals, or clean cuts.",
            )),
        ];
    }
    Vec::new()
}

/// `drift_on_every_shot`: not every full-frame shot (3+) drifts 0.5% to 5%.
pub fn check_drift_on_every_shot(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let shots: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|i| {
            matches!(i.kind.as_str(), "image" | "video")
                && !view.is_helper_layer(i)
                && view.covers_frame(i)
        })
        .collect();
    if shots.len() < 3 {
        return Vec::new();
    }
    let drifting = shots
        .iter()
        .filter(|s| {
            let mut min_w = f64::INFINITY;
            let mut max_w = 0.0_f64;
            for i in 0..view.times.len() {
                if s.samples.opacity[i] >= 0.4 {
                    let w = box_at(s, i).width();
                    min_w = min_w.min(w);
                    max_w = max_w.max(w);
                }
            }
            if !min_w.is_finite() || min_w <= 0.0 {
                return false;
            }
            let drift = (max_w - min_w) / min_w;
            (0.005..=0.05).contains(&drift)
        })
        .count();
    if drifting == shots.len() {
        return vec![Finding::new(
            "drift_on_every_shot",
            Severity::Warn,
            format!(
                "All {} full-frame shots use the same tiny 0.5% to 5% Ken Burns drift.",
                shots.len()
            ),
        )
        .with_fix(FixSpec::hint(
            "Vary camera movement: hold some shots still and give key moments bolder framing changes.",
        ))];
    }
    Vec::new()
}

/// `even_shot_lengths`: 6+ shots need stdev/mean >= 0.6 (or as even as saved references).
pub fn check_even_shot_lengths(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let cut_times = view.cuts();
    if cut_times.len() < 5 {
        return Vec::new();
    }
    let mut lens = Vec::new();
    let mut prev = 0.0_f64;
    for &c in &cut_times {
        if c > prev + 0.05 {
            lens.push(c - prev);
            prev = c;
        }
    }
    if view.duration > prev + 0.05 {
        lens.push(view.duration - prev);
    }
    if lens.len() < 6 {
        return Vec::new();
    }
    let mean = lens.iter().sum::<f64>() / lens.len() as f64;
    if mean <= 0.0 {
        return Vec::new();
    }
    let var = lens.iter().map(|l| (l - mean).powi(2)).sum::<f64>() / lens.len() as f64;
    let cv = var.sqrt() / mean;

    let mut ref_floor = 0.6_f64;
    let ref_cvs: Vec<f64> = ctx
        .references
        .iter()
        .filter_map(|r| {
            let sl = &r.fingerprint.as_ref()?.shot_lengths;
            if sl.len() < 6 {
                return None;
            }
            let m = sl.iter().sum::<f64>() / sl.len() as f64;
            if m <= 0.0 {
                return None;
            }
            let v = sl.iter().map(|x| (x - m).powi(2)).sum::<f64>() / sl.len() as f64;
            Some(v.sqrt() / m)
        })
        .collect();
    if ref_cvs.len() >= 2
        && let Some(min_cv) = ref_cvs.into_iter().reduce(f64::min)
    {
        ref_floor = ref_floor.min(min_cv);
    }

    if cv < ref_floor {
        return vec![
            Finding::new(
                "even_shot_lengths",
                Severity::Warn,
                format!(
                    "{} shots have uniform lengths (stdev/mean {:.2}, target >= {:.2}).",
                    lens.len(),
                    cv,
                    ref_floor
                ),
            )
            .with_measured(format!("{:.2}", cv), format!(">= {:.2}", ref_floor))
            .with_fix(FixSpec::hint(
                "Contrast short rhythmic cuts with longer breathing holds.",
            )),
        ];
    }
    Vec::new()
}

/// `split_card_layout`: no >=160px display type beside a small framed card on a flat frame for >=4s.
pub fn check_split_card_layout(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let big_texts: Vec<&ViewItem> = view
        .reading_texts()
        .into_iter()
        .filter(|t| t.font_size.unwrap_or(0.0) >= 160.0)
        .collect();
    if big_texts.is_empty() {
        return Vec::new();
    }
    let cards: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|i| {
            matches!(i.kind.as_str(), "rect" | "ellipse" | "group" | "image")
                && !view.is_helper_layer(i)
        })
        .collect();
    let mut out = Vec::new();
    for bt in big_texts {
        let run_list = runs(view.times.len(), |i| {
            if bt.samples.opacity[i] < 0.5 {
                return false;
            }
            let tb = box_at(bt, i);
            let has_side_card = cards.iter().any(|c| {
                c.id != bt.id && c.samples.opacity[i] >= 0.5 && {
                    let cb = box_at(c, i);
                    let fs = view.frame_share(cb);
                    (0.05..=0.35).contains(&fs) && area(intersection(tb, cb)) <= 0.0
                }
            });
            let has_footage = view
                .items
                .iter()
                .any(|m| m.kind == "video" && m.samples.opacity[i] >= 0.5 && view.covers_frame(m));
            has_side_card && !has_footage
        });
        if let Some(r) = longest_run(&run_list) {
            let (start, end, dur) = run_times(view, r);
            if dur >= 4.0 {
                out.push(
                    Finding::new(
                        "split_card_layout",
                        Severity::Warn,
                        format!(
                            "Oversized type {} sits beside a small card on a flat frame for {:.2}s.",
                            ctx.format_item_name(Some(&bt.name)),
                            dur
                        ),
                    )
                    .with_item(bt.id.clone())
                    .with_span(start, end)
                    .with_fix(FixSpec::hint(
                        "Replace the static split-card slide with full-bleed motion or varied composition.",
                    )),
                );
            }
        }
    }
    out
}

/// `page_chrome`: tracked uppercase labels <40px shown for >8s.
pub fn check_page_chrome(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for item in view.reading_texts() {
        let fs = item.font_size.unwrap_or(24.0);
        if fs < 40.0 && item.letter_spacing.unwrap_or(0.0) >= 2.0 {
            let (start, end) = item_span(view, item);
            let dur = end - start;
            if dur > 8.0 {
                out.push(
                    Finding::new(
                        "page_chrome",
                        Severity::Warn,
                        format!(
                            "Tracked small label {} stays on screen for {:.1}s (limit 8s).",
                            ctx.format_item_name(Some(&item.name)),
                            dur
                        ),
                    )
                    .with_item(item.id.clone())
                    .with_span(start, end)
                    .with_fix(FixSpec::hint(
                        "Remove persistent webpage chrome or limit its duration.",
                    )),
                );
            }
        }
    }
    out
}

/// `pen_too_thin`: advice that drawn pen strokes should be >=2px at output size.
pub fn check_pen_too_thin(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for item in &view.items {
        let Some(_drawn) = item.drawn.as_ref() else {
            continue;
        };
        let min_stroke = item.stroke.as_ref().map(|s| s.width).unwrap_or(2.0);
        if min_stroke > 0.0 && min_stroke < 2.0 {
            out.push(
                Finding::new(
                    "pen_too_thin",
                    Severity::Info,
                    format!(
                        "Drawn layer {} has stroke width {:.1}px (recommend >= 2px).",
                        ctx.format_item_name(Some(&item.name)),
                        min_stroke
                    ),
                )
                .with_item(item.id.clone())
                .with_measured(format!("{:.1}px", min_stroke), ">= 2px")
                .with_fix(FixSpec::hint(
                    "Increase stroke width to at least 2px for crisp rendering.",
                )),
            );
        }
    }
    out
}

/// `boil_too_fast`: advice that hand-drawn boil rate should be <=15/s (8..12 ideal).
pub fn check_boil_too_fast(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for item in &view.items {
        let Some(drawn) = item.drawn.as_ref() else {
            continue;
        };
        let boil = drawn.pen_boil.max(drawn.roughen_boil);
        if boil > 15.0 {
            out.push(
                Finding::new(
                    "boil_too_fast",
                    Severity::Info,
                    format!(
                        "Drawn layer {} boils at {:.1}/s (recommend <= 15/s, ideal 8 to 12/s).",
                        ctx.format_item_name(Some(&item.name)),
                        boil
                    ),
                )
                .with_item(item.id.clone())
                .with_measured(format!("{:.1}/s", boil), "<= 15/s")
                .with_fix(FixSpec::hint(
                    "Lower boil rate to 8 to 12 frames per second.",
                )),
            );
        }
    }
    out
}

/// `doodle_clutter`: advice that at most 2 doodles show on screen simultaneously.
pub fn check_doodle_clutter(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let doodles: Vec<&ViewItem> = view.items.iter().filter(|i| i.drawn.is_some()).collect();
    if doodles.len() < 3 {
        return Vec::new();
    }
    for (i, &t) in view.times.iter().enumerate() {
        let shown: Vec<String> = doodles
            .iter()
            .filter(|d| d.samples.opacity[i] >= 0.25)
            .map(|d| d.id.clone())
            .collect();
        if shown.len() > 2 {
            return vec![
                Finding::new(
                    "doodle_clutter",
                    Severity::Info,
                    format!(
                        "{} doodles appear simultaneously at {:.2}s (recommend <= 2).",
                        shown.len(),
                        t
                    ),
                )
                .with_items(shown)
                .with_time(t)
                .with_fix(FixSpec::hint(
                    "Stagger hand-drawn accents so at most two share the screen.",
                )),
            ];
        }
    }
    Vec::new()
}

/// `doodle_off_target`: advice that a doodle drawn around a target layer stays on that layer.
pub fn check_doodle_off_target(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for item in &view.items {
        let Some(from) = item.doodle_from.as_ref() else {
            continue;
        };
        let Some(target) = view.item_by_id(&from.layer) else {
            continue;
        };
        for i in 0..view.times.len() {
            if item.samples.opacity[i] < 0.3 || target.samples.opacity[i] < 0.3 {
                continue;
            }
            let db = box_at(item, i);
            let tb = box_at(target, i);
            let pad_tb = Rect::new(
                tb.x0 - tb.width() * 0.3,
                tb.y0 - tb.height() * 0.3,
                tb.x1 + tb.width() * 0.3,
                tb.y1 + tb.height() * 0.3,
            );
            if area(intersection(db, pad_tb)) <= 0.0 {
                out.push(
                    Finding::new(
                        "doodle_off_target",
                        Severity::Info,
                        format!(
                            "Doodle {} drifted off its target layer {} at {:.2}s.",
                            ctx.format_item_name(Some(&item.name)),
                            ctx.format_item_name(Some(&target.name)),
                            view.times[i]
                        ),
                    )
                    .with_item(item.id.clone())
                    .with_other(target.id.clone())
                    .with_time(view.times[i])
                    .with_fix(FixSpec::hint(
                        "Parent the doodle to its target layer or realign its coordinates.",
                    )),
                );
                break;
            }
        }
    }
    out
}

fn rect_contains_center(outer: Rect, inner: Rect) -> bool {
    let cx = (inner.x0 + inner.x1) * 0.5;
    let cy = (inner.y0 + inner.y1) * 0.5;
    cx >= outer.x0 && cx <= outer.x1 && cy >= outer.y0 && cy <= outer.y1
}

fn script_draws_fake_ui_mockup(name: &str, script: &str) -> bool {
    let lower_script = script.to_ascii_lowercase();
    let lower_name = name.to_ascii_lowercase();
    let has_card_draw = lower_script.contains("roundrect") || lower_script.contains("strokerect");
    if !has_card_draw {
        return false;
    }
    // Classic fake macOS/browser traffic-light window dots.
    let has_traffic_lights = (lower_script.contains("#ff5f56") || lower_script.contains("#ff5f57"))
        && (lower_script.contains("#ffbd2e") || lower_script.contains("#febc2e"))
        && (lower_script.contains("#27c93f") || lower_script.contains("#28c840"));
    if has_traffic_lights {
        return true;
    }
    // Fake CSS/HTML card / chat window / skeleton placeholder bars drawn in Canvas2D.
    let ui_tokens = [
        "chat",
        "window",
        "browser",
        "terminal",
        "skeleton",
        "placeholder",
        "mockup",
        "wireframe",
        "card",
        "chrome",
        "topbar",
        "sidebar",
        "bubble",
        "blank",
    ];
    let mentions_ui = ui_tokens
        .iter()
        .any(|tok| lower_name.contains(tok) || lower_script.contains(tok));
    let draws_bars = lower_script.contains("fillrect")
        || lower_script.contains("lineto")
        || lower_script.contains("roundrect");
    let has_repeat_loop = lower_script.contains("for (")
        || lower_script.contains("for(")
        || lower_script.contains("foreach");
    // Outlined card frames filled with repeated inner bars are wireframe mockups even without UI naming.
    let stroked_cards_with_bars = lower_script.contains("roundrect")
        && lower_script.contains("strokerect")
        && lower_script.contains("fillrect")
        && has_repeat_loop;
    (mentions_ui && draws_bars && has_repeat_loop) || stroked_cards_with_bars
}

/// `fake_ui_mockup`: forbids fake CSS/HTML window cards, skeleton placeholder bar cards,
/// and traffic-light browser mockups drawn from shape/script primitives.
pub fn check_fake_ui_mockup(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut flagged_ids: HashSet<String> = HashSet::new();

    // 1. Detect shape-drawn fake CSS cards with inner skeleton bars or 3 window header dots.
    let rects: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|i| i.kind == "rectangle" && !i.scene_background && !view.is_helper_layer(i))
        .collect();
    let ellipses: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|i| i.kind == "ellipse" && !view.is_helper_layer(i))
        .collect();

    for card in &rects {
        if flagged_ids.contains(&card.id) {
            continue;
        }
        'sample_loop: for i in 0..view.times.len() {
            if card.samples.opacity[i] < 0.4 {
                continue;
            }
            let cb = box_at(card, i);
            let share = view.frame_share(cb);
            if !(0.02..=0.80).contains(&share) || cb.width() < 80.0 || cb.height() < 60.0 {
                continue;
            }

            // Skip if real footage or an imported image sits inside this frame (a real framing bezel).
            let frames_real_media = view.items.iter().any(|m| {
                matches!(m.kind.as_str(), "video" | "image")
                    && m.samples.opacity[i] >= 0.4
                    && rect_contains_center(cb, box_at(m, i))
            });
            if frames_real_media {
                continue;
            }

            // Signature A: >= 2 thin horizontal skeleton placeholder bars inside a card rect.
            if share <= 0.55 {
                let skeleton_bars = rects
                    .iter()
                    .filter(|bar| {
                        bar.id != card.id && bar.samples.opacity[i] >= 0.35 && {
                            let bb = box_at(bar, i);
                            let bw = bb.width();
                            let bh = bb.height();
                            (1.5..=18.0).contains(&bh)
                                && bw >= 24.0
                                && bw <= cb.width() * 0.92
                                && (bw / bh.max(1.0)) >= 4.0
                                && rect_contains_center(cb, bb)
                        }
                    })
                    .count();
                if skeleton_bars >= 2 {
                    flagged_ids.insert(card.id.clone());
                    out.push(
                        Finding::new(
                            "fake_ui_mockup",
                            Severity::Error,
                            format!(
                                "Fake CSS/HTML wireframe card {} draws {} skeleton placeholder bars from shapes at {:.2}s.",
                                ctx.format_item_name(Some(&card.name)),
                                skeleton_bars,
                                view.times[i]
                            ),
                        )
                        .with_item(card.id.clone())
                        .with_time(view.times[i])
                        .with_fix(FixSpec::hint(
                            "Remove fake wireframe/CSS UI cards; use real imported screenshots or footage (screen-detail, cut_out) instead.",
                        )),
                    );
                    break 'sample_loop;
                }
            }

            // Signature B: >= 3 small circular header dots aligned across the top bar of a window rect.
            let top_band_end = cb.y0 + (cb.height() * 0.24).clamp(18.0, 64.0);
            let mut dot_ys: Vec<f64> = Vec::new();
            for dot in &ellipses {
                if dot.samples.opacity[i] < 0.35 {
                    continue;
                }
                let db = box_at(dot, i);
                let dw = db.width();
                let dh = db.height();
                if (4.0..=26.0).contains(&dw)
                    && (4.0..=26.0).contains(&dh)
                    && (dw - dh).abs() <= 4.0
                    && db.y0 >= cb.y0
                    && db.y1 <= top_band_end
                    && rect_contains_center(cb, db)
                {
                    dot_ys.push((db.y0 + db.y1) * 0.5);
                }
            }
            if dot_ys.len() >= 3 {
                dot_ys.sort_by(|a, b| a.total_cmp(b));
                let aligned = dot_ys.windows(3).any(|w| (w[2] - w[0]) <= 8.0);
                if aligned {
                    flagged_ids.insert(card.id.clone());
                    out.push(
                        Finding::new(
                            "fake_ui_mockup",
                            Severity::Error,
                            format!(
                                "Fake browser/window chrome {} draws traffic-light window dots from shapes at {:.2}s.",
                                ctx.format_item_name(Some(&card.name)),
                                view.times[i]
                            ),
                        )
                        .with_item(card.id.clone())
                        .with_time(view.times[i])
                        .with_fix(FixSpec::hint(
                            "Remove fake CSS/HTML window graphics; show real screen recordings or screenshots instead.",
                        )),
                    );
                    break 'sample_loop;
                }
            }
        }
    }

    // 2. Detect script layers that hand-draw fake CSS/HTML window chrome or skeleton cards.
    for layer in &view.scene.layers {
        if let Some(script) = layer.script.as_deref()
            && !flagged_ids.contains(&layer.id)
            && script_draws_fake_ui_mockup(&layer.name, script)
        {
            flagged_ids.insert(layer.id.clone());
            out.push(
                Finding::new(
                    "fake_ui_mockup",
                    Severity::Error,
                    format!(
                        "Script layer {} draws fake CSS/HTML window or skeleton card graphics.",
                        ctx.format_item_name(Some(&layer.name)),
                    ),
                )
                .with_item(layer.id.clone())
                .with_fix(FixSpec::hint(
                    "Replace hand-drawn fake UI window/card scripts with real screenshots, recordings, or authentic editorial motion.",
                )),
            );
        }
    }

    out
}

/// `void_text_monologue`: forbids the AI trope of fading 3+ sequential small/medium centered
/// sentences over an empty dark/dot-grid void without real footage or visual craft.
pub fn check_void_text_monologue(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    if view.duration < 8.0 {
        return Vec::new();
    }
    let texts = view.reading_texts();
    if texts.len() < 3 {
        return Vec::new();
    }

    let end_cutoff = view.duration * 0.85;
    let center_x = view.width * 0.5;
    let center_tol = view.width * 0.12;
    let max_monologue_px = view.height * 0.088;

    let mut distinct_monologue_ids: HashSet<&str> = HashSet::new();
    let void_runs = runs(view.times.len(), |i| {
        let t = view.times[i];
        if t >= end_cutoff {
            return false;
        }
        // Any real video or image layer covering >= 20% of the frame breaks the void-slide trope.
        let has_real_media = view.items.iter().any(|it| {
            matches!(it.kind.as_str(), "video" | "image")
                && it.samples.opacity[i] >= 0.45
                && view.frame_share(box_at(it, i)) >= 0.20
        });
        if has_real_media {
            return false;
        }
        let visible_texts: Vec<&ViewItem> = texts
            .iter()
            .copied()
            .filter(|tx| tx.samples.opacity[i] >= 0.4)
            .collect();
        if visible_texts.is_empty() {
            return false;
        }
        let all_centered_monologue = visible_texts.iter().all(|tx| {
            let b = box_at(tx, i);
            let cx = (b.x0 + b.x1) * 0.5;
            let fs = tx.font_size.unwrap_or(48.0);
            let centered =
                tx.text_align.as_deref() == Some("center") || (cx - center_x).abs() <= center_tol;
            centered && fs <= max_monologue_px
        });
        if all_centered_monologue {
            for tx in visible_texts {
                distinct_monologue_ids.insert(tx.id.as_str());
            }
            true
        } else {
            false
        }
    });

    let total_void_secs: f64 = void_runs.iter().map(|&r| run_times(view, r).2).sum();
    if distinct_monologue_ids.len() >= 3 && total_void_secs >= 4.5 {
        let mut f = Finding::new(
            "void_text_monologue",
            Severity::Error,
            format!(
                "Centered monologue text reveals cycle through {} text layers over a flat void for {:.1}s without real footage or screenshots.",
                distinct_monologue_ids.len(),
                total_void_secs
            ),
        )
        .with_measured(
            format!(
                "{} centered void reveals ({:.1}s)",
                distinct_monologue_ids.len(),
                total_void_secs
            ),
            "< 3 sequential centered void reveals or lead with real footage/screenshots",
        )
        .with_fix(FixSpec::hint(
            "Break the dark-void text-slide monologue: cut to real footage or app captures, vary full-bleed worlds and typography scale instead of fading centered sentences on a blank/dotted canvas.",
        ));
        if let Some(r) = longest_run(&void_runs) {
            let (s, e, _) = run_times(view, r);
            f = f.with_span(s, e);
        }
        return vec![f];
    }

    Vec::new()
}
