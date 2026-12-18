//! Style, craft, restraint, seams, signature, and effect-fit rules (17 rules).
//!
//! Ported from `engine/quality/rules/style.js`, `restraint.js`, `seams.js`,
//! `effectFit.js`, and `signature.js`.

use std::collections::{HashMap, HashSet};

use kino_anim::media_playback_range;
use kino_schema::CueKind;

use crate::check_view::{CheckView, ViewItem, box_at, runs, sec};
use crate::techniques::{
    plate_changes, plates, pulses, technique_counts, techniques_used, text_entrances, transitions,
};
use crate::types::{CheckContext, Finding, FixSpec, SampleRun, Severity, ViewEffect};

const PLAIN_TECHNIQUES: &[&str] = &[
    "cut",
    "type-cut",
    "hold",
    "beat-cut",
    "syncopated",
    "fade-black",
    "dissolve",
    "slow-push",
];

const LOUD_EFFECTS: &[&str] = &[
    "flash",
    "shake",
    "impact-frame",
    "strobe",
    "glitch",
    "rgb-split",
    "zoom-punch",
    "whip-pan",
    "camera-shake",
];

fn is_designed_technique(id: &str) -> bool {
    !PLAIN_TECHNIQUES.contains(&id)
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

/// `text_slides`: in >=8s video, text over still/flat/dimmed background <=25%, no card >3s, <3 cards of >=1.2s (end aside).
pub fn check_text_slides(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    if view.duration < 8.0 {
        return Vec::new();
    }
    let texts = view.reading_texts();
    if texts.is_empty() {
        return Vec::new();
    }
    let end_cutoff = view.duration * 0.85;
    let slide_runs = runs(view.times.len(), |i| {
        let t = view.times[i];
        if t >= end_cutoff {
            return false;
        }
        let has_text = texts.iter().any(|tx| tx.samples.opacity[i] >= 0.4);
        if !has_text {
            return false;
        }
        let has_active_footage = view.items.iter().any(|it| {
            it.samples.opacity[i] >= 0.6
                && ((it.kind == "video" && view.frame_share(box_at(it, i)) >= 0.25)
                    || (it.kind == "image"
                        && view.frame_share(box_at(it, i)) >= 0.25
                        && view.moving_at(it, t, None)))
        });
        !has_active_footage
    });

    let mut total_slide = 0.0_f64;
    let mut long_card: Option<(f64, f64)> = None;
    let mut cards_12 = 0usize;
    for r in slide_runs {
        let (s, e, d) = run_times(view, r);
        total_slide += d;
        if d > 3.0 && long_card.is_none() {
            long_card = Some((s, e));
        }
        if d >= 1.2 {
            cards_12 += 1;
        }
    }

    if total_slide / view.duration > 0.25 || long_card.is_some() || cards_12 >= 3 {
        let mut f = Finding::new(
            "text_slides",
            Severity::Warn,
            format!(
                "Text over still flat frames covers {:.0}% of the edit ({} cards >= 1.2s).",
                (total_slide / view.duration) * 100.0,
                cards_12
            ),
        )
        .with_measured(
            format!("{:.0}%", (total_slide / view.duration) * 100.0),
            "<= 25%, no card > 3s, < 3 cards",
        )
        .with_fix(FixSpec::hint(
            "Set text over active footage or add purposeful camera/graphic motion.",
        ));
        if let Some((s, e)) = long_card {
            f = f.with_span(s, e);
        }
        return vec![f];
    }
    Vec::new()
}

/// `few_techniques`: video >=8s needs >=1 designed device (>=2 from 70s).
pub fn check_few_techniques(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    if view.duration < 8.0 {
        return Vec::new();
    }
    let used = techniques_used(view);
    let designed: Vec<&String> = used.keys().filter(|t| is_designed_technique(t)).collect();
    let min_needed = if view.duration >= 70.0 { 2 } else { 1 };
    if designed.len() < min_needed {
        return vec![
            Finding::new(
                "few_techniques",
                Severity::Warn,
                format!(
                    "Video uses {} designed techniques (need at least {} for {:.0}s runtime).",
                    designed.len(),
                    min_needed,
                    view.duration
                ),
            )
            .with_measured(format!("{}", designed.len()), format!(">= {}", min_needed))
            .with_fix(FixSpec::hint(
                "Introduce a signature visual device or designed move and repeat it as a motif.",
            )),
        ];
    }
    Vec::new()
}

/// `plain_beats`: key beats (hook, reveal, payoff) with footage hold a designed technique.
pub fn check_plain_beats(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if view.duration < 8.0 {
        return Vec::new();
    }
    let has_footage = view
        .items
        .iter()
        .any(|i| matches!(i.kind.as_str(), "video" | "image") && !view.is_helper_layer(i));
    if !has_footage {
        return Vec::new();
    }
    let mut key_windows: Vec<(String, f64, f64)> = Vec::new();
    if let Some(style) = ctx.style.as_ref() {
        for beat in &style.spine {
            let r = beat.role.to_ascii_lowercase();
            if matches!(r.as_str(), "hook" | "reveal" | "payoff" | "signature") {
                key_windows.push((beat.role.clone(), beat.from, beat.to));
            }
        }
    }
    if key_windows.is_empty() {
        key_windows.push(("hook".to_string(), 0.0, 2.5_f64.min(view.duration)));
        key_windows.push((
            "payoff".to_string(),
            (view.duration - 2.5).max(0.0),
            view.duration,
        ));
    }

    let mut plain = Vec::new();
    for (name, from, to) in &key_windows {
        let has_move = view.moves.iter().any(|m| {
            m.start <= *to && m.end >= *from && m.tags.iter().any(|t| is_designed_technique(t))
        });
        let has_fx = view.effects.iter().any(|ef| {
            ef.start <= *to
                && ef.end >= *from
                && !matches!(ef.effect.as_str(), "blur" | "color-grade")
        });
        let has_mask_or_cutout = view.items.iter().any(|it| {
            let (s, e) = item_span(view, it);
            s <= *to && e >= *from && (it.mask_id.is_some() || it.cutout_of.is_some())
        });
        if !has_move && !has_fx && !has_mask_or_cutout {
            plain.push((name.clone(), *from, *to));
        }
    }

    let all_plain = !plain.is_empty() && plain.len() == key_windows.len();
    plain
        .into_iter()
        .map(|(name, from, to)| {
            let mut f = Finding::new(
                "plain_beats",
                Severity::Warn,
                format!(
                    "Key beat \"{}\" ({:.2}s to {:.2}s) has no designed technique.",
                    name, from, to
                ),
            )
            .with_span(from, to)
            .with_fix(FixSpec::hint(
                "Add a designed move, reveal, or transition on the key beat.",
            ));
            if all_plain {
                f.final_gate = true;
            }
            f
        })
        .collect()
}

/// `technique_repeat`: monotony guard (non-cut transition <75% on 4+, loud accent <=3 or 1/15s, entrance <75%).
pub fn check_technique_repeat(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    let used = techniques_used(view);
    let counts: HashMap<String, usize> = technique_counts(&used).into_iter().collect();

    let trans = transitions(view);
    if trans.len() >= 4 {
        let mut by_kind: HashMap<&str, usize> = HashMap::new();
        for t in &trans {
            if let Some(tag) = t.tag {
                *by_kind.entry(tag).or_insert(0) += 1;
            }
        }
        let non_cut_total = trans.iter().filter(|t| t.tag != Some("cut")).count();
        for (kind, cnt) in by_kind {
            if kind != "cut" && cnt >= 4 && (cnt as f64 / non_cut_total.max(1) as f64) >= 0.75 {
                let wanted = ctx
                    .style
                    .as_ref()
                    .map(|s| s.backed.iter().any(|b| b == kind))
                    .unwrap_or(false);
                if !wanted {
                    out.push(
                        Finding::new(
                            "technique_repeat",
                            Severity::Warn,
                            format!(
                                "Transition \"{}\" repeats {} times (over 75% of transitions).",
                                kind, cnt
                            ),
                        )
                        .with_measured(format!("{}x", cnt), "< 75%")
                        .with_fix(FixSpec::hint(
                            "Mix hard cuts with varied transitions so the device stays special.",
                        )),
                    );
                }
            }
        }
    }

    let accent_limit = (view.duration / 15.0).ceil().max(3.0) as usize;
    for &acc in &["flash", "camera-shake", "glitch", "rgb-split"] {
        let cnt = counts.get(acc).copied().unwrap_or(0);
        if cnt > accent_limit {
            out.push(
                Finding::new(
                    "technique_repeat",
                    Severity::Warn,
                    format!(
                        "Loud accent \"{}\" fires {} times (limit {} for {:.0}s).",
                        acc, cnt, accent_limit, view.duration
                    ),
                )
                .with_measured(format!("{}x", cnt), format!("<= {}x", accent_limit))
                .with_fix(FixSpec::hint(
                    "Reserve loud accents for the strongest hits.",
                )),
            );
        }
    }

    let ents: Vec<_> = text_entrances(view)
        .into_iter()
        .filter(|e| e.tag.is_some())
        .collect();
    if ents.len() >= 5 {
        let mut by_ent: HashMap<&str, usize> = HashMap::new();
        for e in &ents {
            if let Some(tag) = e.tag {
                *by_ent.entry(tag).or_insert(0) += 1;
            }
        }
        for (kind, cnt) in by_ent {
            if kind == "type-cut" {
                continue;
            }
            let wanted = ctx
                .style
                .as_ref()
                .is_some_and(|s| s.backed.iter().any(|b| b == kind));
            if !wanted && cnt as f64 / ents.len() as f64 >= 0.75 {
                out.push(
                    Finding::new(
                        "technique_repeat",
                        Severity::Warn,
                        format!(
                            "Text entrance \"{}\" is used on {} of {} texts (>= 75%).",
                            kind,
                            cnt,
                            ents.len()
                        ),
                    )
                    .with_fix(FixSpec::hint("Vary text entrance styles across roles.")),
                );
                break;
            }
        }
    }
    out
}

/// `metronome`: shot lengths spread by >=20%.
pub fn check_metronome(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let cut_times = view.cuts();
    if cut_times.len() < 4 {
        return Vec::new();
    }
    let mut lens: Vec<f64> = Vec::new();
    let mut prev = 0.0_f64;
    for &c in &cut_times {
        if c > prev + 0.05 {
            lens.push(c - prev);
            prev = c;
        }
    }
    if lens.len() < 4 {
        return Vec::new();
    }
    let min_l = lens.iter().copied().fold(f64::INFINITY, f64::min);
    let max_l = lens.iter().copied().fold(0.0_f64, f64::max);
    let spread = (max_l - min_l) / min_l.max(0.01);
    if spread < 0.20 {
        return vec![
            Finding::new(
                "metronome",
                Severity::Warn,
                format!(
                    "Shot lengths vary by only {:.0}% ({:.2}s to {:.2}s, target >= 20% spread).",
                    spread * 100.0,
                    min_l,
                    max_l
                ),
            )
            .with_measured(format!("{:.0}%", spread * 100.0), ">= 20%")
            .with_fix(FixSpec::hint(
                "Break the metronome by pairing shorter cuts with a longer hold.",
            )),
        ];
    }
    Vec::new()
}

/// `cut_motivation`: with >=8 cuts, <=40% fall on no beat, cue, word edge, or motion peak.
pub fn check_cut_motivation(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let cut_times = view.cuts();
    if cut_times.len() < 8 {
        return Vec::new();
    }
    let frame_tol = (1.0 / view.fps).max(0.04);
    let beat_times: Vec<f64> = view.cues.iter().map(|c| c.time).collect();
    let bpm_step = view
        .rhythm
        .as_ref()
        .filter(|r| r.bpm > 0.0)
        .map(|r| 30.0 / r.bpm);
    let offset = view.rhythm.as_ref().map(|r| r.offset).unwrap_or(0.0);

    let mut word_edges: Vec<f64> = Vec::new();
    for entry in &ctx.speech {
        if let (Some(tr), Some(layer)) = (entry.transcript.as_ref(), view.layer_of(&entry.layer_id))
            && layer.visible
            && layer.volume > 0.01
        {
            for w in kino_audio_plan::speech::speech_words(&view.scene, &[layer], tr) {
                word_edges.push(w.start);
                word_edges.push(w.end);
            }
        }
    }

    let mut unmotivated = 0usize;
    for &ct in &cut_times {
        let on_cue = beat_times.iter().any(|&bt| (bt - ct).abs() <= frame_tol);
        let on_grid = bpm_step
            .map(|step| {
                let phase = ((ct - offset) / step).fract().abs();
                phase * step <= frame_tol || (1.0 - phase) * step <= frame_tol
            })
            .unwrap_or(false);
        let on_word = word_edges.iter().any(|&we| (we - ct).abs() <= 0.10);
        let idx = view.frame_at(ct);
        let on_motion = view.items.iter().any(|it| {
            it.samples.opacity[idx] >= 0.25 && view.speed_at(it, idx) >= view.width * 0.25
        });
        if !on_cue && !on_grid && !on_word && !on_motion {
            unmotivated += 1;
        }
    }

    let share = unmotivated as f64 / cut_times.len() as f64;
    if share > 0.40 {
        return vec![
            Finding::new(
                "cut_motivation",
                Severity::Warn,
                format!(
                    "{} of {} cuts ({:.0}%) land off-beat and off-action (limit 40%).",
                    unmotivated,
                    cut_times.len(),
                    share * 100.0
                ),
            )
            .with_measured(format!("{:.0}%", share * 100.0), "<= 40%")
            .with_fix(FixSpec::hint(
                "Align cuts to beats, speech pauses, or peaks of visible motion.",
            )),
        ];
    }
    Vec::new()
}

/// `beat_kick`: at most 5 identical small scale pulses (kicks).
pub fn check_beat_kick(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let p = pulses(view);
    if p.len() > 5 {
        return vec![
            Finding::new(
                "beat_kick",
                Severity::Warn,
                format!(
                    "{} identical small scale kicks detected (limit 5).",
                    p.len()
                ),
            )
            .with_time(p[5].at)
            .with_measured(format!("{}", p.len()), "<= 5")
            .with_fix(FixSpec::hint(
                "Keep beat kicks for key accents instead of pulsing every beat.",
            )),
        ];
    }
    Vec::new()
}

/// `flat_sections`: adjacent sections should differ in >=2 of cut rate, motion, picture, and framing scale.
pub fn check_flat_sections(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let secs = view.sections();
    if secs.len() < 2 {
        return Vec::new();
    }
    let cut_times = view.cuts();
    let mut stats: Vec<(f64, f64, bool, f64)> = Vec::new();
    for sec in &secs {
        let dur = (sec.end - sec.start).max(0.1);
        let cut_rate = cut_times
            .iter()
            .filter(|&&c| c >= sec.start && c < sec.end)
            .count() as f64
            / dur;
        let mut spd_sum = 0.0_f64;
        let mut spd_n = 0usize;
        let mut has_pic = false;
        let mut scale_sum = 0.0_f64;
        let mut scale_n = 0usize;
        for (i, &t) in view.times.iter().enumerate() {
            if t < sec.start || t >= sec.end {
                continue;
            }
            for it in &view.items {
                if it.samples.opacity[i] < 0.3 {
                    continue;
                }
                spd_sum += view.speed_at(it, i);
                spd_n += 1;
                let b = box_at(it, i);
                if matches!(it.kind.as_str(), "video" | "image") && view.frame_share(b) >= 0.25 {
                    has_pic = true;
                }
                scale_sum += view.frame_share(b);
                scale_n += 1;
            }
        }
        stats.push((
            cut_rate,
            if spd_n > 0 {
                spd_sum / spd_n as f64
            } else {
                0.0
            },
            has_pic,
            if scale_n > 0 {
                scale_sum / scale_n as f64
            } else {
                0.0
            },
        ));
    }

    let mut out = Vec::new();
    for i in 0..stats.len() - 1 {
        let (cr0, m0, p0, s0) = stats[i];
        let (cr1, m1, p1, s1) = stats[i + 1];
        let mut diffs = 0usize;
        if (cr1 - cr0).abs() / cr0.max(0.2) >= 0.35 {
            diffs += 1;
        }
        if (m1 - m0).abs() / m0.max(10.0) >= 0.35 {
            diffs += 1;
        }
        if p0 != p1 {
            diffs += 1;
        }
        if (s1 - s0).abs() >= 0.20 {
            diffs += 1;
        }
        if diffs < 2 {
            out.push(
                Finding::new(
                    "flat_sections",
                    Severity::Info,
                    format!(
                        "Sections {} and {} (at {:.2}s) feel too similar (differ in {} of 4 dimensions).",
                        i + 1,
                        i + 2,
                        secs[i + 1].start,
                        diffs
                    ),
                )
                .with_time(secs[i + 1].start)
                .with_fix(FixSpec::hint(
                    "Change pacing, camera framing, or visual density between adjacent sections.",
                )),
            );
            break;
        }
    }
    out
}

/// `style_avoided`: no technique the style spec avoids (error when `avoids_by_you`, warn when guessed).
pub fn check_style_avoided(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let Some(style) = ctx.style.as_ref() else {
        return Vec::new();
    };
    if style.avoids.is_empty() {
        return Vec::new();
    }
    let used = techniques_used(view);
    let sev = if style.avoids_by_you {
        Severity::Error
    } else {
        Severity::Warn
    };
    let mut out = Vec::new();
    for avoided in &style.avoids {
        if used.contains_key(avoided) {
            out.push(
                Finding::new(
                    "style_avoided",
                    sev,
                    format!(
                        "Scene uses avoided technique \"{}\" from the style spec.",
                        avoided
                    ),
                )
                .with_measured(avoided.clone(), "avoided by style spec")
                .with_fix(FixSpec::hint(
                    "Remove the avoided technique or waive_check a deliberate exception.",
                )),
            );
        }
    }
    out
}

/// `style_wanted`: techniques the style spec wants (backed by a ref or user words) are used.
pub fn check_style_wanted(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let Some(style) = ctx.style.as_ref() else {
        return Vec::new();
    };
    if style.backed.is_empty() {
        return Vec::new();
    }
    let used = techniques_used(view);
    let mut out = Vec::new();
    for wanted in &style.backed {
        if wanted == "cut" || wanted == "type-cut" {
            continue;
        }
        if !used.contains_key(wanted) {
            out.push(
                Finding::new(
                    "style_wanted",
                    Severity::Warn,
                    format!(
                        "Style spec asks for \"{}\" but it does not appear in the edit.",
                        wanted
                    ),
                )
                .with_measured("missing", wanted.clone())
                .with_fix(FixSpec::hint(format!(
                    "Incorporate \"{wanted}\" where it serves the edit."
                ))),
            );
        }
    }
    out
}

/// The deck's cards and set piece as used and unused by the scene (engine/deck.js deckUse over
/// deckInPlay): when the references, the spec's moments or the picked idea's signature already
/// name the type, a type card that was only drawn is left out. A made card counts when the scene
/// holds it; the set piece when one of its tags shows or the scene holds it. check's made line
/// counts the same cards.
pub fn deck_use(
    deck: &crate::types::DeckSpec,
    style: Option<&crate::types::StyleContext>,
    shown: impl Fn(&str) -> bool,
) -> (Vec<String>, Vec<String>) {
    let type_set = style.is_some_and(|style| {
        let moments = style.moments.iter().map(|moment| &moment.tag);
        style.backed.iter().chain(moments).any(|tag| {
            crate::techniques::technique_of(tag).is_some_and(|entry| entry.group == "type")
        })
    });
    let (mut on, mut off) = (Vec::new(), Vec::new());
    for card in &deck.cards {
        let group = card.group.as_deref().unwrap_or("");
        let why = card.why.as_deref().unwrap_or("");
        if type_set && group == "type" && why != "spec" && why != "signature" {
            continue;
        }
        let hit = shown(&card.tag) || (group == "made" && deck.moves_used.contains(&card.tag));
        if hit { &mut on } else { &mut off }.push(card.tag.clone());
    }
    if let Some(piece) = &deck.set_piece {
        let hit = piece.tags.iter().any(|tag| shown(tag)) || deck.moves_used.contains(&piece.name);
        if hit { &mut on } else { &mut off }.push(piece.name.clone());
    }
    (on, off)
}

/// `deck_unused`: the project's deck (notes deck) mostly unused: a video of 8 s or more shows
/// fewer than half of its cards (`deckUnused`). The unused cards ride on the finding, so check's
/// advice line names them and a call for the first.
pub fn check_deck_unused(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if view.duration < 8.0 {
        return Vec::new();
    }
    let Some(deck) = ctx.deck.as_ref() else {
        return Vec::new();
    };
    let counts = techniques_used(view);
    let (used, unused) = deck_use(deck, ctx.style.as_ref(), |tag| {
        counts.get(tag).is_some_and(|list| !list.is_empty())
    });
    let total = used.len() + unused.len();
    if total == 0 || used.len() * 2 >= total {
        return Vec::new();
    }
    let seed = match &deck.seed {
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(value) if !value.is_null() => value.to_string(),
        _ => "undefined".to_string(),
    };
    let named = if used.is_empty() {
        String::new()
    } else {
        format!(" ({})", used.join(", "))
    };
    let build: Vec<String> = unused
        .iter()
        .take(2)
        .map(|tag| match crate::techniques::technique_of(tag) {
            Some(entry) => format!("{tag} ({})", entry.fits),
            None => match deck
                .cards
                .iter()
                .find(|card| card.tag == *tag)
                .and_then(|card| card.line.as_deref())
            {
                Some(line) => format!("{tag} ({line})"),
                None => tag.clone(),
            },
        })
        .collect();
    let mut finding = Finding::new(
        "deck_unused",
        Severity::Info,
        format!(
            "{} leaves {} of the deck (seed {seed}) unused, so it drifts back to the default edit.",
            view.scene_name,
            unused.join(", ")
        ),
    )
    .with_measured(
        format!("{} of {total} cards used{named}", used.len()),
        format!("at least {} of the deck's {total}", total.div_ceil(2)),
    )
    .with_fix(FixSpec::hint(format!(
        "Build {}, or swap a card that does not fit: notes {{action:\"deck\", swap:{{out, in, why}}}}.",
        build.join(" and ")
    )));
    finding.unused = unused;
    vec![finding]
}

/// `busy_edit`: <=3 designed devices, designed moves on <=40% of 5+ shots, <=2 text looks.
pub fn check_busy_edit(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    if view.duration < 8.0 {
        return Vec::new();
    }
    let used = techniques_used(view);
    let designed: Vec<&String> = used.keys().filter(|t| is_designed_technique(t)).collect();
    let mut reasons = Vec::new();
    if designed.len() > 3 {
        reasons.push(format!("{} designed devices (limit 3)", designed.len()));
    }
    let text_looks: HashSet<(Option<String>, i32, Option<String>)> = view
        .reading_texts()
        .into_iter()
        .map(|t| {
            (
                t.font_family.clone(),
                t.font_size.unwrap_or(24.0).round() as i32,
                t.fill.as_ref().map(|p| format!("{p:?}")),
            )
        })
        .collect();
    if text_looks.len() > 2 {
        reasons.push(format!(
            "{} distinct text looks (limit 2)",
            text_looks.len()
        ));
    }
    let shot_count = plates(view).len();
    if shot_count >= 5 && (view.moves.len() as f64 / shot_count as f64) > 0.40 {
        reasons.push(format!(
            "designed moves on {:.0}% of shots (limit 40%)",
            (view.moves.len() as f64 / shot_count as f64) * 100.0
        ));
    }
    if !reasons.is_empty() {
        return vec![
            Finding::new(
                "busy_edit",
                Severity::Info,
                format!("Edit may feel cluttered: {}.", reasons.join("; ")),
            )
            .with_fix(FixSpec::hint(
                "Simplify to a tight vocabulary of 2 to 3 devices and 1 to 2 text looks.",
            )),
        ];
    }
    Vec::new()
}

fn filter_look(name: &str) -> Option<&str> {
    let rest = name.strip_prefix("Filter ")?;
    let mut parts = rest.splitn(2, ' ');
    let look = parts.next()?;
    if look.is_empty() || !look.bytes().all(|b| b.is_ascii_lowercase() || b == b'-') {
        return None;
    }
    if let Some(tail) = parts.next()
        && (tail.is_empty() || !tail.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    Some(look)
}

/// `restraint`: stray transition, stacked color grades, reused footage moments, or letterboxed footage (`rules/restraint.js:175-283`).
pub fn check_restraint(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    const GRADES: &[&str] = &[
        "curves",
        "lut",
        "color-wheels",
        "white-balance",
        "hue-saturation",
        "color-look",
    ];
    const TRANSITION_TAGS: &[&str] = &[
        "dissolve",
        "blur-through",
        "zoom-through",
        "whip-pan",
        "mask-wipe",
        "glitch-hit",
        "flash",
        "push-transition",
    ];
    const AT_CHANGE: f64 = 0.35;
    const REUSE: f64 = 0.5;

    let mut out = Vec::new();

    // 1. Stray transitions (off a shot change, capped at 3)
    let change_times: Vec<f64> = plate_changes(view).into_iter().map(|c| c.at).collect();
    let trans_list = transitions(view);
    let mut strays: Vec<(&str, f64)> = Vec::new();
    let used = techniques_used(view);
    for (tag, uses) in &used {
        if !TRANSITION_TAGS.contains(&tag.as_str()) {
            continue;
        }
        for u in uses {
            if !change_times
                .iter()
                .any(|&at| (at - u.at).abs() <= AT_CHANGE)
                && !trans_list
                    .iter()
                    .any(|tr| tr.tag == Some(tag.as_str()) && (tr.at - u.at).abs() <= AT_CHANGE)
            {
                strays.push((tag.as_str(), u.at));
            }
        }
    }
    for (tag, at) in strays.into_iter().take(3) {
        out.push(
            Finding::new(
                "restraint",
                Severity::Warn,
                format!(
                    "A {} at {} s in {} is not at a shot change: an effect between changes reads as decoration.",
                    tag,
                    sec(at),
                    view.scene_name
                ),
            )
            .with_time(sec(at))
            .with_measured(
                format!("{tag} at {} s, no shot change within {AT_CHANGE} s", sec(at)),
                "transitions only where one shot gives way to another",
            )
            .with_fix(FixSpec::hint("Move it onto the cut it belongs to, or remove it.")),
        );
    }

    // 2. Stacked grades
    let grades: Vec<&ViewEffect> = view
        .effects
        .iter()
        .filter(|ef| GRADES.contains(&ef.effect.as_str()))
        .collect();
    for a in 0..grades.len() {
        for b in (a + 1)..grades.len() {
            let (one, two) = (grades[a], grades[b]);
            if one.item_id != two.item_id {
                continue;
            }
            if let (Some(l1), Some(l2)) = (
                one.name.as_deref().and_then(filter_look),
                two.name.as_deref().and_then(filter_look),
            ) && l1 == l2
            {
                continue;
            }
            let from = one.start.max(two.start);
            let to = one.end.min(two.end);
            if to - from > 0.1 {
                out.push(
                    Finding::new(
                        "restraint",
                        Severity::Warn,
                        format!(
                            "Layer \"{}\" has two grades at once ({} and {}).",
                            one.item_id, one.effect, two.effect
                        ),
                    )
                    .with_item(one.item_id.clone())
                    .with_time(sec(from))
                    .with_fix(FixSpec::hint(
                        "End the first grade where the second starts, or keep one and set its values.",
                    )),
                );
            }
        }
    }

    // 3. Reused footage moments (skipping move-owned layers!)
    let videos: Vec<(&ViewItem, f64, f64, f64)> = view
        .items
        .iter()
        .filter(|i| i.kind == "video" && i.src.is_some())
        .filter_map(|i| {
            let layer = view.layer_of(&i.id)?;
            if !layer.visible {
                return None;
            }
            let r = media_playback_range(layer, view.duration)?;
            if r.remapped {
                return None;
            }
            let speed = layer.media_speed.unwrap_or(1.0).abs();
            let speed = if speed > 0.0 { speed } else { 1.0 };
            Some((i, r.start, r.offset, r.offset + r.duration * speed))
        })
        .collect();
    for i in 0..videos.len() {
        for j in (i + 1)..videos.len() {
            let (a, a_at, a_from, a_to) = videos[i];
            let (b, b_at, b_from, b_to) = videos[j];
            if a.src != b.src || a.move_id.is_some() || b.move_id.is_some() {
                continue;
            }
            let ov = a_to.min(b_to) - a_from.max(b_from);
            if ov >= REUSE && (a_at - b_at).abs() > REUSE {
                out.push(
                    Finding::new(
                        "restraint",
                        Severity::Warn,
                        format!(
                            "The same footage moment plays twice ({}, {}): {}s overlap.",
                            ctx.format_item_name(Some(&a.name)),
                            ctx.format_item_name(Some(&b.name)),
                            sec(ov)
                        ),
                    )
                    .with_items(vec![a.id.clone(), b.id.clone()])
                    .with_time(sec(a_at.max(b_at)))
                    .with_fix(FixSpec::hint(
                        "Give the second use another part of the file (mediaOffset) or another clip.",
                    )),
                );
            }
        }
    }

    // 4. Letterboxed video footage
    let video_items: Vec<&ViewItem> = view.items.iter().filter(|i| i.kind == "video").collect();
    for &item in &video_items {
        if video_items
            .iter()
            .any(|other| other.id != item.id && other.src.is_some() && other.src == item.src)
        {
            continue;
        }
        let mut run = 0usize;
        for idx in 0..view.times.len() {
            let b = box_at(item, idx);
            let wide = b.width() / view.width;
            let tall = b.height() / view.height;
            let barred = item.samples.opacity[idx] >= 0.5
                && ((wide >= 0.97 && tall < 0.90 && tall > 0.30)
                    || (tall >= 0.97 && wide < 0.90 && wide > 0.30));
            run = if barred { run + 1 } else { 0 };
            if run as f64 / view.fps >= 1.0 {
                let start_idx = idx + 1 - run;
                out.push(
                    Finding::new(
                        "restraint",
                        Severity::Warn,
                        format!(
                            "{} leaves bars at {} s: letterboxed B-roll looks unfinished.",
                            ctx.format_item_name(Some(&item.name)),
                            sec(view.times[start_idx])
                        ),
                    )
                    .with_item(item.id.clone())
                    .with_time(sec(view.times[start_idx]))
                    .with_fix(FixSpec::hint(
                        "Fill the frame with objectFit:\"cover\" or put a blurred copy of the clip behind it.",
                    )),
                );
                break;
            }
        }
    }

    out
}

/// `seam_lock`: picture changes near a song seam (within 0.2s) must land within 1 frame of it.
pub fn check_seam_lock(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let seams: Vec<&kino_schema::Cue> = view
        .cues
        .iter()
        .filter(|c| matches!(c.kind, CueKind::Marker) && c.fitted == Some(true))
        .collect();
    if seams.is_empty() {
        return Vec::new();
    }
    let frame = (1.0 / view.fps).max(0.035);
    let cut_times = view.cuts();
    let mut out = Vec::new();

    for seam in seams {
        let near_cut = cut_times
            .iter()
            .copied()
            .min_by(|a, b| (a - seam.time).abs().total_cmp(&(b - seam.time).abs()));
        if let Some(ct) = near_cut {
            let diff = (ct - seam.time).abs();
            if diff > frame && diff <= 0.20 {
                out.push(
                    Finding::new(
                        "seam_lock",
                        Severity::Warn,
                        format!(
                            "Cut at {:.2}s misses song seam at {:.2}s by {:.0} ms (must land within 1 frame).",
                            ct,
                            seam.time,
                            diff * 1000.0
                        ),
                    )
                    .with_time(ct)
                    .with_measured(
                        format!("{:.0}ms", diff * 1000.0),
                        format!("<= {:.0}ms", frame * 1000.0),
                    )
                    .with_fix(FixSpec::hint("Snap the cut time to match the song seam exactly.")),
                );
            }
        }
    }
    out
}

/// `rest_fit`: during music rests (dropout to return <=4s), no cut/accent/fast move starts.
pub fn check_rest_fit(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for ct in view.cuts() {
        if view.in_rest(ct) {
            out.push(
                Finding::new(
                    "rest_fit",
                    Severity::Warn,
                    format!(
                        "Cut at {:.2}s lands inside a music rest (hold or slow push until the return).",
                        ct
                    ),
                )
                .with_time(ct)
                .with_fix(FixSpec::hint("Move the cut to the music return cue.")),
            );
            break;
        }
    }
    out
}

/// `effect_fit`: in a music edit, loud effects must land on a motivating cue, respect rest/spacing, and avoid excessive shake.
pub fn check_effect_fit(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let cues: Vec<f64> = view
        .cues
        .iter()
        .filter(|c| matches!(c.kind, CueKind::Accent | CueKind::Marker | CueKind::Beat))
        .map(|c| c.time)
        .collect();
    if cues.is_empty() {
        return Vec::new();
    }
    let cut_times = view.cuts();
    let two_frames = (2.0 / view.fps).max(0.07);
    let mut out = Vec::new();

    for ef in &view.effects {
        if !LOUD_EFFECTS.contains(&ef.effect.as_str()) {
            continue;
        }
        let motivated = cues
            .iter()
            .any(|&ct| ef.start <= ct + 0.01 && ct - ef.start <= two_frames)
            || cut_times
                .iter()
                .any(|&ct| (ct - ef.start).abs() <= two_frames);
        if !motivated {
            out.push(
                Finding::new(
                    "effect_fit",
                    Severity::Warn,
                    format!(
                        "Loud effect \"{}\" on \"{}\" at {:.2}s has no motivating cue or cut.",
                        ef.effect, ef.item_id, ef.start
                    ),
                )
                .with_item(ef.item_id.clone())
                .with_time(ef.start)
                .with_fix(FixSpec::hint(
                    "Align loud effects with a weighted accent cue or cut (up to 2 frames early).",
                )),
            );
        }
        if view.in_rest(ef.start) {
            out.push(
                Finding::new(
                    "effect_fit",
                    Severity::Warn,
                    format!(
                        "Loud effect \"{}\" fires inside a music rest at {:.2}s.",
                        ef.effect, ef.start
                    ),
                )
                .with_item(ef.item_id.clone())
                .with_time(ef.start)
                .with_fix(FixSpec::hint(
                    "Move the effect out of the rest onto the return cue.",
                )),
            );
        }
    }

    for bh in &view.behaviors {
        if bh.kind == "wiggle" && bh.rate > view.fps / 3.0 {
            out.push(
                Finding::new(
                    "effect_fit",
                    Severity::Warn,
                    format!(
                        "Shake on \"{}\" runs at {:.1} Hz (over one third of {:.0} fps).",
                        bh.item_id, bh.rate, view.fps
                    ),
                )
                .with_item(bh.item_id.clone())
                .with_time(bh.start)
                .with_fix(FixSpec::hint("Lower wiggle rate below fps/3.")),
            );
        }
    }
    out
}

/// `signature_missing`: with `style.idea`, needs a signature range holding a designed technique or full-frame visual.
pub fn check_signature_missing(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let Some(style) = ctx.style.as_ref() else {
        return Vec::new();
    };
    if style
        .idea
        .as_deref()
        .map(|s| s.trim().is_empty())
        .unwrap_or(true)
    {
        return Vec::new();
    }
    if style.signature_ranges.is_empty() {
        return vec![Finding::new(
            "signature_missing",
            Severity::Warn,
            "Style spec defines an idea, but no signature range (spine signature beat or signatures[].at) is set.",
        )
        .with_fix(FixSpec::hint(
            "Mark the signature moment in style.spine or style.signatures and build a designed payoff there.",
        ))];
    }

    let mut any_built = false;
    for r in &style.signature_ranges {
        let has_move = view.moves.iter().any(|m| {
            m.start <= r.to && m.end >= r.from && m.tags.iter().any(|t| is_designed_technique(t))
        });
        let has_full_media = view.items.iter().any(|it| {
            matches!(it.kind.as_str(), "video" | "image" | "script")
                && view.covers_frame(it)
                && (0..view.times.len()).any(|i| {
                    view.times[i] >= r.from && view.times[i] <= r.to && it.samples.opacity[i] >= 0.4
                })
        });
        if has_move || has_full_media {
            any_built = true;
            break;
        }
    }
    if !any_built {
        let r = &style.signature_ranges[0];
        return vec![Finding::new(
            "signature_missing",
            Severity::Warn,
            format!(
                "Signature range ({:.2}s to {:.2}s) lacks a designed technique or full-frame visual.",
                r.from, r.to
            ),
        )
        .with_span(r.from, r.to)
        .with_fix(FixSpec::hint(
            "Build the planned signature visual inside the designated range.",
        ))];
    }
    Vec::new()
}
