//! Direction, narrative spine, brand consistency, house-memory, and reference rules (21 rules).

use std::collections::{BTreeMap, HashMap, HashSet};

use kino_schema::{CueKind, VideoType};

use crate::check_view::{
    CheckView, ViewItem, area, box_at, fill_colors_at, hex_rgba, intersection, longest_run,
    luminance, paint_colors, runs,
};
use crate::programs::{fills_at, letters_near};
use crate::signatures::{
    layout_distance, layout_moments, same_structure, same_type, structure_alike,
    structure_signature, type_alike, type_signature,
};
use crate::techniques::techniques_used;
use crate::types::{CheckContext, Finding, FixSpec, Rect, SampleRun, SeenProgramHow, Severity};

fn normalize_plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = true;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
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

fn is_logo_item(item: &ViewItem, ctx: &CheckContext<'_>) -> bool {
    if item.role.as_deref() == Some("logo") {
        return true;
    }
    if let Some(asset) = ctx
        .style
        .as_ref()
        .and_then(|s| s.logo.as_ref())
        .and_then(|l| l.asset.as_deref())
        && item.src.as_deref() == Some(asset)
    {
        return true;
    }
    let l = item.name.to_ascii_lowercase();
    l.contains("logo") || l.contains("wordmark") || l == "mark"
}

/// `spine_drift`: with `style.spine`, no >2s gap, problem beat by max(3s, 15%), one payoff with only end after, beats in order.
pub fn check_spine_drift(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let Some(style) = ctx.style.as_ref() else {
        return Vec::new();
    };
    if style.spine.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let spine = &style.spine;

    let mut prev_from = -1.0_f64;
    let mut payoffs = Vec::new();
    for (idx, beat) in spine.iter().enumerate() {
        if beat.from > view.duration + 0.05 || beat.to > view.duration + 0.5 {
            out.push(
                Finding::new(
                    "spine_drift",
                    Severity::Info,
                    format!(
                        "Spine beat \"{}\" ({:.2}s to {:.2}s) runs past the scene end ({:.2}s).",
                        beat.role, beat.from, beat.to, view.duration
                    ),
                )
                .with_time(beat.from),
            );
        }
        if beat.from + 0.05 < prev_from {
            out.push(
                Finding::new(
                    "spine_drift",
                    Severity::Info,
                    format!(
                        "Spine beat \"{}\" at {:.2}s is out of chronological order.",
                        beat.role, beat.from
                    ),
                )
                .with_time(beat.from),
            );
        }
        prev_from = beat.from;
        if beat.role.eq_ignore_ascii_case("payoff") {
            payoffs.push(idx);
        }
        if beat.role.eq_ignore_ascii_case("problem") {
            let limit = (view.duration * 0.15).max(3.0);
            if beat.from > limit + 0.1 {
                out.push(
                    Finding::new(
                        "spine_drift",
                        Severity::Info,
                        format!(
                            "Problem beat starts at {:.2}s (must arrive by {:.2}s).",
                            beat.from, limit
                        ),
                    )
                    .with_time(beat.from),
                );
            }
        }
    }

    let mut sorted = spine.clone();
    sorted.sort_by(|a, b| a.from.total_cmp(&b.from));
    let mut covered_to = 0.0_f64;
    for beat in &sorted {
        if beat.from - covered_to > 2.0 {
            out.push(
                Finding::new(
                    "spine_drift",
                    Severity::Info,
                    format!(
                        "No spine beat covers {:.2}s to {:.2}s ({:.2}s gap, limit 2s).",
                        covered_to,
                        beat.from,
                        beat.from - covered_to
                    ),
                )
                .with_span(covered_to, beat.from),
            );
        }
        covered_to = covered_to.max(beat.to);
    }
    if view.duration - covered_to > 2.0 {
        out.push(
            Finding::new(
                "spine_drift",
                Severity::Info,
                format!(
                    "No spine beat covers the final {:.2}s (limit 2s).",
                    view.duration - covered_to
                ),
            )
            .with_span(covered_to, view.duration),
        );
    }

    if payoffs.len() > 1 {
        let second = &spine[payoffs[1]];
        out.push(
            Finding::new(
                "spine_drift",
                Severity::Info,
                format!(
                    "Second payoff beat at {:.2}s dilutes the climax.",
                    second.from
                ),
            )
            .with_time(second.from),
        );
    }
    if let Some(&p_idx) = payoffs.first() {
        for after in &spine[p_idx + 1..] {
            let r = after.role.to_ascii_lowercase();
            if !matches!(r.as_str(), "end" | "outro" | "cta" | "tag" | "payoff") {
                out.push(
                    Finding::new(
                        "spine_drift",
                        Severity::Info,
                        format!(
                            "Story beat \"{}\" comes after the payoff at {:.2}s.",
                            after.role, after.from
                        ),
                    )
                    .with_time(after.from),
                );
            }
        }
    }
    out
}

/// `rejected_text`: no on-screen text matches a phrase the user rejected (`style.rejected`).
pub fn check_rejected_text(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let Some(style) = ctx.style.as_ref() else {
        return Vec::new();
    };
    if style.rejected.is_empty() {
        return Vec::new();
    }
    let rejected: Vec<(String, &String)> = style
        .rejected
        .iter()
        .map(|r| (normalize_plain(r), r))
        .filter(|(n, _)| !n.is_empty())
        .collect();
    if rejected.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    for item in view.reading_texts() {
        let Some(txt) = item.text.as_deref() else {
            continue;
        };
        let norm = normalize_plain(txt);
        for (rej_norm, raw) in &rejected {
            if norm.contains(rej_norm.as_str()) {
                let (start, _) = item_span(view, item);
                out.push(
                    Finding::new(
                        "rejected_text",
                        Severity::Error,
                        format!(
                            "{} shows rejected phrase \"{}\".",
                            ctx.format_item_name(Some(&item.name)),
                            raw
                        ),
                    )
                    .with_item(item.id.clone())
                    .with_time(start)
                    .with_fix(FixSpec::hint("Remove or rewrite the rejected copy.")),
                );
                break;
            }
        }
    }
    out
}

fn is_quoted_text(text: &str) -> bool {
    let t = text.trim();
    t.starts_with('"')
        || t.starts_with('\u{201C}')
        || t.starts_with('\u{2018}')
        || t.starts_with('\'')
}

fn is_stat_text(text: &str) -> bool {
    let mut s = text.trim();
    if let Some(rest) = s
        .strip_prefix('+')
        .or_else(|| s.strip_prefix('-'))
        .or_else(|| s.strip_prefix('\u{2212}'))
        .or_else(|| s.strip_prefix('~'))
        .or_else(|| s.strip_prefix('\u{2248}'))
    {
        s = rest.trim_start();
    }
    if let Some(rest) = s
        .strip_prefix('$')
        .or_else(|| s.strip_prefix('\u{20AC}'))
        .or_else(|| s.strip_prefix('\u{00A3}'))
        .or_else(|| s.strip_prefix('\u{00A5}'))
    {
        s = rest.trim_start();
    }
    let bytes = s.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_digit() {
        return false;
    }
    let mut i = 0;
    while i < bytes.len()
        && (bytes[i].is_ascii_digit() || matches!(bytes[i], b'.' | b',' | b':' | b'/'))
    {
        i += 1;
    }
    let unit = s[i..].trim().to_ascii_lowercase();
    matches!(
        unit.as_str(),
        "" | "%"
            | "x"
            | "\u{00D7}"
            | "k"
            | "m"
            | "bn"
            | "ms"
            | "s"
            | "h"
            | "min"
            | "fps"
            | "px"
            | "gb"
            | "mb"
            | "tb"
            | "km"
            | "kg"
            | "+"
    )
}

fn family_key(f: Option<&str>) -> String {
    f.unwrap_or("Inter").trim().to_ascii_lowercase()
}

fn type_role(view: &CheckView, item: &ViewItem) -> Option<&'static str> {
    if matches!(
        item.role.as_deref(),
        Some("logo" | "decor" | "background" | "ui")
    ) {
        return None;
    }
    let txt = item.text.as_deref().unwrap_or("");
    let (body_min, head_min, _) = view.type_limits();
    let drawn = view.drawn_size(item);
    let big = drawn >= head_min;
    if big && (item.counter || is_stat_text(txt)) {
        return Some("stat");
    }
    if item.counter {
        return None;
    }
    if item.role.as_deref() == Some("subhead") {
        return Some("subhead");
    }
    if big || matches!(item.role.as_deref(), Some("headline" | "hero")) {
        return Some("display");
    }
    if is_quoted_text(txt) {
        return Some("speech");
    }
    if matches!(item.role.as_deref(), Some("label" | "cta")) {
        return Some("label");
    }
    if item.role.as_deref() == Some("body") {
        return Some("body");
    }
    if item.role.as_deref() == Some("caption") {
        return Some("caption");
    }
    if drawn < body_min {
        return Some("label");
    }
    if txt.split_whitespace().count() <= 3 {
        Some("label")
    } else {
        Some("caption")
    }
}

fn voice_of(view: &CheckView, item: &ViewItem) -> String {
    let chain = view.chain_of(item);
    if let Some(&top) = chain.last()
        && top.id != item.id
        && top.kind == "group"
        && item.name.starts_with(&format!("{}-", top.name))
    {
        return format!("track {}", top.name);
    }
    let Some(kino_schema::Paint::Solid(color)) = item.fill.as_ref() else {
        return "no color".to_string();
    };
    if let Some(rgba) = hex_rgba(color) {
        format!("#{:02x}{:02x}{:02x}", rgba[0], rgba[1], rgba[2])
    } else {
        color.trim().to_ascii_lowercase()
    }
}

/// `role_font_drift`: one font family per text role (display may use brand pair) and consistent caption size within 15%.
pub fn check_role_font_drift(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut voiced: BTreeMap<&str, BTreeMap<String, Vec<&ViewItem>>> = BTreeMap::new();
    for item in view.reading_texts() {
        if is_logo_item(item, ctx) {
            continue;
        }
        let Some(role) = type_role(view, item) else {
            continue;
        };
        let voice = if matches!(role, "caption" | "speech") {
            voice_of(view, item)
        } else {
            String::new()
        };
        voiced
            .entry(role)
            .or_default()
            .entry(voice)
            .or_default()
            .push(item);
    }

    let brand_keys: Vec<String> = ctx
        .brand_fonts
        .iter()
        .map(|f| f.trim().to_ascii_lowercase())
        .collect();
    let mut out = Vec::new();

    for (role, voices_map) in voiced {
        let mut voice_entries: Vec<(String, Vec<&ViewItem>)> = voices_map.into_iter().collect();
        voice_entries.sort_by_key(|a| std::cmp::Reverse(a.1.len()));
        let multi_voice = voice_entries.len() > 1;

        for (v_idx, (voice, all)) in voice_entries.into_iter().enumerate() {
            let role_name = if multi_voice && !voice.is_empty() {
                format!("{role} (voice {voice})")
            } else {
                role.to_string()
            };
            // The style bible's face for the role (speech uses the quote face, else the caption
            // face); only the role's main voice keeps it.
            let bible_role = if role == "speech" {
                if ctx
                    .style
                    .as_ref()
                    .is_some_and(|s| s.fonts.contains_key("quote"))
                {
                    "quote"
                } else {
                    "caption"
                }
            } else {
                role
            };
            let bible = (v_idx == 0)
                .then(|| ctx.style.as_ref().and_then(|s| s.fonts.get(bible_role)))
                .flatten();
            let bible_has_role = bible.is_some();
            let bible_family: Option<String> = bible
                .and_then(|face| face.get("family"))
                .and_then(|family| family.as_str())
                .filter(|family| !family.trim().is_empty())
                .map(str::to_string);
            let items: Vec<&ViewItem> = if role == "label" {
                if bible_has_role {
                    all.into_iter()
                        .filter(|i| matches!(i.role.as_deref(), Some("label" | "cta")))
                        .collect()
                } else {
                    Vec::new()
                }
            } else {
                all
            };
            if items.len() < if bible_has_role { 1 } else { 2 } {
                continue;
            }

            // The families in the order they first show: (key, family, items).
            let mut families: Vec<(String, String, Vec<&ViewItem>)> = Vec::new();
            for &it in &items {
                let key = family_key(it.font_family.as_deref());
                match families.iter_mut().find(|(k, ..)| *k == key) {
                    Some(entry) => entry.2.push(it),
                    None => families.push((
                        key,
                        it.font_family
                            .clone()
                            .unwrap_or_else(|| "Inter".to_string()),
                        vec![it],
                    )),
                }
            }
            let brand_pair = role == "display"
                && !bible_has_role
                && !brand_keys.is_empty()
                && families.iter().all(|(k, ..)| brand_keys.contains(k));
            let off_bible = bible_family.as_ref().is_some_and(|family| {
                let key = family_key(Some(family));
                !families.iter().any(|(k, ..)| *k == key)
            });
            if !brand_pair && (families.len() > 1 || off_bible) {
                // Keep the bible's family, else the most used one the brand allows.
                let mut ranked: Vec<&(String, String, Vec<&ViewItem>)> = families.iter().collect();
                ranked.sort_by_key(|a| std::cmp::Reverse(a.2.len()));
                let keep = bible_family.clone().unwrap_or_else(|| {
                    ranked
                        .iter()
                        .find(|(k, ..)| brand_keys.contains(k))
                        .unwrap_or(&ranked[0])
                        .1
                        .clone()
                });
                let keep_key = keep.trim().to_ascii_lowercase();
                let off: Vec<&ViewItem> = items
                    .iter()
                    .copied()
                    .filter(|it| family_key(it.font_family.as_deref()) != keep_key)
                    .collect();
                // A family of kino's own that no reference and not the person chose is never what
                // a line is moved to on its own: the fix stays a call for the agent.
                let keep_name = super::typography::family_key(&keep);
                let unchosen = ctx.saved_ref_count > 0
                    && super::typography::kino_own().contains(&keep_name)
                    && !super::typography::DEFAULT_FONTS.contains(&keep_name.as_str())
                    && !brand_keys.contains(&keep_name)
                    && !super::typography::chosen_families(ctx, true).contains(&keep_name);
                if let Some(&first_off) = off.first() {
                    let (t0, _) = item_span(view, first_off);
                    let names: Vec<String> = off
                        .iter()
                        .take(3)
                        .map(|i| ctx.format_item_name(Some(&i.name)))
                        .collect();
                    let more = if off.len() > 3 {
                        format!(" +{}", off.len() - 3)
                    } else {
                        String::new()
                    };
                    let measured = families
                        .iter()
                        .map(|(_, family, items)| format!("{family} ×{}", items.len()))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let required = match &bible_family {
                        Some(family) => format!("the style bible's {family} for {role_name} text"),
                        None => format!("one family for {role_name} text"),
                    };
                    out.push(
                        Finding::new(
                            "role_font_drift",
                            Severity::Warn,
                            format!(
                                "{role_name} text uses {} families: {}{more} differ from {keep}. One family per role keeps the video one voice.",
                                families.len(),
                                names.join(", ")
                            ),
                        )
                        .with_item(first_off.id.clone())
                        .with_items(off.iter().map(|i| i.id.clone()).collect())
                        .with_time(t0)
                        .with_measured(format!("{role_name} in {measured}"), required)
                        .with_fix(FixSpec::Font {
                            item_ids: off.iter().map(|i| i.id.clone()).collect(),
                            family: keep.clone(),
                            weight: None,
                            style: None,
                            nearest: true,
                            auto: !unchosen,
                            why: Some(format!("{role_name} text in {keep}")),
                        }),
                    );
                }
            }

            if let Some(finding) =
                size_drift(view, ctx, role, &role_name, bible_role, bible, &items)
            {
                out.push(finding);
            }
        }
    }
    out
}

/// The size half of `role_font_drift`. Display type may step in
/// size (a title and its second line), and labels and stats too; captions, speech and body may
/// not. A bible size the person's words do not name is the agent's guess: captions and speech
/// then keep one size among themselves, and display or label text off it is information only.
fn size_drift(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    role: &str,
    role_name: &str,
    bible_role: &str,
    bible: Option<&serde_json::Value>,
    items: &[&ViewItem],
) -> Option<Finding> {
    const SIZE_SPREAD: f64 = 0.15;
    let bible_size = bible
        .and_then(|face| face.get("size"))
        .and_then(serde_json::Value::as_f64)
        .filter(|size| *size != 0.0 && size.is_finite());
    if matches!(role, "subhead" | "stat" | "quote")
        || (matches!(role, "label" | "display") && bible_size.is_none())
    {
        return None;
    }
    // The bible's size counts as given when the person's quote names it as a whole number.
    let size_given = bible_size.is_some_and(|size| {
        let said = ctx
            .style
            .as_ref()
            .filter(|style| style.fonts_backed)
            .and_then(|style| style.quote.as_deref())
            .unwrap_or("");
        let wanted = (size.round() as i64).to_string();
        said.match_indices(&wanted).any(|(at, _)| {
            let before = said[..at].chars().next_back();
            let after = said[at + wanted.len()..].chars().next();
            !before.is_some_and(|c| c.is_ascii_digit())
                && !after.is_some_and(|c| c.is_ascii_digit())
        })
    });
    let guessed_size = bible_size.is_some() && !size_given;
    let own_size = guessed_size && matches!(role, "caption" | "speech");
    let size_from = if own_size { None } else { bible_size };
    let sizes: Vec<f64> = items.iter().map(|item| view.drawn_size(item)).collect();
    // The most used rounded size, the first one seen on a tie (`mostUsed`).
    let mut counts: Vec<(f64, usize)> = Vec::new();
    for size in &sizes {
        let size = size.round();
        match counts.iter_mut().find(|(s, _)| *s == size) {
            Some(entry) => entry.1 += 1,
            None => counts.push((size, 1)),
        }
    }
    let common = counts
        .iter()
        .fold(None::<(f64, usize)>, |best, &(s, c)| match best {
            Some((_, n)) if n >= c => best,
            _ => Some((s, c)),
        })
        .map_or(0.0, |(s, _)| s);
    if own_size && items.len() < 2 {
        return None;
    }
    let target = size_from.unwrap_or(common);
    let near = |index: usize| (sizes[index] - target).abs() / target <= SIZE_SPREAD;
    let on_size: Vec<&ViewItem> = (0..items.len())
        .filter(|&i| near(i))
        .map(|i| items[i])
        .collect();
    let beside_on_size = |item: &ViewItem| {
        on_size.iter().any(|other| {
            !std::ptr::eq(*other, item)
                && (0..view.times.len()).any(|at| {
                    item.samples.opacity.get(at).is_some_and(|o| *o > 0.3)
                        && other.samples.opacity.get(at).is_some_and(|o| *o > 0.3)
                })
        })
    };
    let odd: Vec<&ViewItem> = (0..items.len())
        .filter(|&i| !near(i) && !(role == "display" && beside_on_size(items[i])))
        .map(|i| items[i])
        .collect();
    let first_odd = *odd.first()?;
    let as_info = guessed_size && !own_size;
    let (t0, _) = item_span(view, first_odd);
    let names = |count: usize| {
        odd.iter()
            .take(count)
            .map(|item| ctx.format_item_name(Some(&item.name)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut seen: Vec<i64> = Vec::new();
    for size in &sizes {
        let size = size.round() as i64;
        if !seen.contains(&size) {
            seen.push(size);
        }
    }
    let measured = format!(
        "{role_name} at {} px",
        seen.iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    );
    let spread = (SIZE_SPREAD * 100.0).round();
    let required = match size_from {
        Some(size) => format!(
            "the style bible's {} px{} for {role_name} text (within {spread}%)",
            super::typography::js_number(size),
            if as_info { " (a guess)" } else { "" }
        ),
        None => format!("one size for {role_name} text (within {spread}%)"),
    };
    let target_px = target.round();
    let against = if size_from.is_some() {
        format!("the style says ({bible_role} {target_px} px)")
    } else {
        format!("the others ({target_px} px)")
    };
    let info = if as_info {
        format!(
            " Information only: {target_px} px is the agent's guess (the person did not give it), so the size on screen stands unless it reads wrong."
        )
    } else {
        String::new()
    };
    let message = format!(
        "{} {} {role_name} text at another size than {against}.{info}",
        names(3),
        if odd.len() == 1 { "is" } else { "are" }
    );
    let hint = if as_info {
        format!(
            "Keep the size if it reads right and set style.fonts.{bible_role}.size to it (notes brief); only a size the person gives is held."
        )
    } else {
        format!(
            "Set fontSize {target_px} on {} (update_layer){}, or give a title the role headline.",
            names(4),
            if size_from.is_some() {
                format!(", or change style.fonts.{bible_role}.size (notes brief)")
            } else {
                String::new()
            }
        )
    };
    Some(
        Finding::new(
            "role_font_drift",
            if as_info {
                Severity::Info
            } else {
                Severity::Warn
            },
            message,
        )
        .with_item(first_odd.id.clone())
        .with_items(odd.iter().map(|item| item.id.clone()).collect())
        .with_time(t0)
        .with_measured(measured, required)
        .with_fix(FixSpec::hint(hint)),
    )
}

/// `vocabulary_budget`: with `style.moves`, no designed technique outside the chosen moves/wants.
pub fn check_vocabulary_budget(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let Some(style) = ctx.style.as_ref() else {
        return Vec::new();
    };
    if style.moves.is_empty() {
        return Vec::new();
    }
    let allowed: HashSet<&str> = style
        .moves
        .iter()
        .chain(style.wants.iter())
        .map(String::as_str)
        .collect();
    let plain = [
        "cut",
        "type-cut",
        "hold",
        "beat-cut",
        "syncopated",
        "slow-push",
        "fade-black",
        "dissolve",
    ];
    let used = techniques_used(view);
    let extras: Vec<String> = used
        .keys()
        .filter(|t| !plain.contains(&t.as_str()) && !allowed.contains(t.as_str()))
        .cloned()
        .collect();
    if !extras.is_empty() {
        return vec![
            Finding::new(
                "vocabulary_budget",
                Severity::Info,
                format!(
                    "Techniques outside style.moves vocabulary: {}.",
                    extras.join(", ")
                ),
            )
            .with_fix(FixSpec::hint(
                "Stick to the declared style.moves vocabulary or update style.moves.",
            )),
        ];
    }
    Vec::new()
}

/// `brand_consistency`: one logo treatment shown at most twice (or `style.logo.max`).
pub fn check_brand_consistency(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let logos: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|i| is_logo_item(i, ctx) && !view.is_helper_layer(i))
        .collect();
    if logos.is_empty() {
        return Vec::new();
    }
    let max_appearances = ctx
        .style
        .as_ref()
        .and_then(|s| s.logo.as_ref())
        .and_then(|l| l.max)
        .unwrap_or(2);
    let mut out = Vec::new();

    if logos.len() > max_appearances {
        out.push(
            Finding::new(
                "brand_consistency",
                Severity::Warn,
                format!(
                    "Logo appears {} times (limit {}).",
                    logos.len(),
                    max_appearances
                ),
            )
            .with_items(logos.iter().map(|l| l.id.clone()).collect())
            .with_measured(
                format!("{}x", logos.len()),
                format!("<= {}x", max_appearances),
            )
            .with_fix(FixSpec::hint(
                "Limit logo appearances to opener and end card.",
            )),
        );
    }

    let treatments: HashSet<(String, Option<String>, Option<String>)> = logos
        .iter()
        .map(|l| (l.kind.clone(), l.src.clone(), l.font_family.clone()))
        .collect();
    if treatments.len() > 1 {
        out.push(
            Finding::new(
                "brand_consistency",
                Severity::Warn,
                format!(
                    "Logo uses {} different treatments across the scene.",
                    treatments.len()
                ),
            )
            .with_fix(FixSpec::hint(
                "Use one consistent logo asset or lockup treatment.",
            )),
        );
    }
    out
}

/// `accent_budget`: with `style.accent`, its color covers at most `share` of the frame for >1s.
pub fn check_accent_budget(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let Some(accent) = ctx.style.as_ref().and_then(|s| s.accent.as_ref()) else {
        return Vec::new();
    };
    let Some(target_rgb) = hex_rgba(&accent.color) else {
        return Vec::new();
    };
    let frame_area = view.frame_area().max(1.0);
    let over_runs = runs(view.times.len(), |i| {
        let mut covered = 0.0_f64;
        for item in &view.items {
            if item.samples.opacity[i] < 0.25 {
                continue;
            }
            let colors = fill_colors_at(item, i);
            let matches_accent = colors.iter().any(|c| {
                hex_rgba(c)
                    .map(|rgb| {
                        let dr = (rgb[0] as i32 - target_rgb[0] as i32).abs();
                        let dg = (rgb[1] as i32 - target_rgb[1] as i32).abs();
                        let db = (rgb[2] as i32 - target_rgb[2] as i32).abs();
                        dr + dg + db < 45
                    })
                    .unwrap_or(false)
            });
            if matches_accent {
                covered += area(box_at(item, i)) / frame_area;
            }
        }
        covered > accent.share
    });
    if let Some(r) = longest_run(&over_runs) {
        let (start, end, dur) = run_times(view, r);
        if dur > 1.0 {
            return vec![
                Finding::new(
                    "accent_budget",
                    Severity::Warn,
                    format!(
                        "Accent color {} exceeds its {:.0}% frame budget for {:.2}s.",
                        accent.color,
                        accent.share * 100.0,
                        dur
                    ),
                )
                .with_span(start, end)
                .with_fix(FixSpec::hint(
                    "Keep the accent color reserved for focal highlights.",
                )),
            ];
        }
    }
    Vec::new()
}

/// `pacing_jump`: median shot length changes <=3x between neighboring 8s windows unless motivated.
pub fn check_pacing_jump(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    if view.duration < 16.0 {
        return Vec::new();
    }
    let cut_times = view.cuts();
    if cut_times.len() < 4 {
        return Vec::new();
    }
    let windows = (view.duration / 8.0).floor() as usize;
    let mut medians = Vec::new();
    for w in 0..windows {
        let t0 = w as f64 * 8.0;
        let t1 = t0 + 8.0;
        let mut pts = vec![t0];
        pts.extend(cut_times.iter().copied().filter(|&c| c > t0 && c < t1));
        pts.push(t1);
        let mut lens: Vec<f64> = pts.windows(2).map(|p| p[1] - p[0]).collect();
        lens.sort_by(|a, b| a.total_cmp(b));
        medians.push(lens[lens.len() / 2]);
    }
    for i in 0..medians.len().saturating_sub(1) {
        let a = medians[i].max(0.1);
        let b = medians[i + 1].max(0.1);
        let ratio = (a / b).max(b / a);
        let edge = (i + 1) as f64 * 8.0;
        let motivated = view.cues.iter().any(|c| (c.time - edge).abs() <= 1.0);
        if ratio > 3.0 && !motivated {
            return vec![
                Finding::new(
                    "pacing_jump",
                    Severity::Info,
                    format!(
                        "Median shot length jumps {:.1}x around {:.0}s with no cue or story beat.",
                        ratio, edge
                    ),
                )
                .with_time(edge)
                .with_measured(format!("{:.1}x", ratio), "<= 3.0x")
                .with_fix(FixSpec::hint(
                    "Motivate major pace shifts with a music cue or story beat.",
                )),
            ];
        }
    }
    Vec::new()
}

/// `ending_count`: after the last story beat (or last 20%), at most 2 closing beats >=1.5s apart.
pub fn check_ending_count(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let start_tail = ctx
        .style
        .as_ref()
        .and_then(|s| s.spine.last().map(|b| b.from))
        .unwrap_or(view.duration * 0.80);
    let mut closings: Vec<f64> = view
        .items
        .iter()
        .filter(|i| {
            let (s, _) = item_span(view, i);
            s >= start_tail
                && (is_logo_item(i, ctx) || matches!(i.role.as_deref(), Some("headline" | "cta")))
        })
        .map(|i| item_span(view, i).0)
        .collect();
    closings.sort_by(|a, b| a.total_cmp(b));
    let mut distinct: Vec<f64> = Vec::new();
    for t in closings {
        if distinct.last().map(|&prev| t - prev >= 1.5).unwrap_or(true) {
            distinct.push(t);
        }
    }
    if distinct.len() > 2 {
        return vec![
            Finding::new(
                "ending_count",
                Severity::Warn,
                format!(
                    "Ending stacks {} separate closing beats after {:.1}s (limit 2).",
                    distinct.len(),
                    start_tail
                ),
            )
            .with_time(distinct[2])
            .with_measured(format!("{}", distinct.len()), "<= 2")
            .with_fix(FixSpec::hint(
                "Consolidate closing titles and logo into one decisive ending beat.",
            )),
        ];
    }
    Vec::new()
}

/// `template_end`: video >=8s does not end on centered name/logo over smaller line on still/dark frame for >=1.5s.
pub fn check_template_end(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    if view.duration < 8.0 {
        return Vec::new();
    }
    let tail_start = (view.duration - 1.5).max(0.0);
    let idx = view.frame_at((tail_start + view.duration) * 0.5);
    let has_video = view
        .items
        .iter()
        .any(|i| i.kind == "video" && i.samples.opacity[idx] >= 0.7 && view.covers_frame(i));
    if has_video {
        return Vec::new();
    }
    let visible_texts: Vec<&ViewItem> = view
        .reading_texts()
        .into_iter()
        .filter(|t| {
            let (s, e) = item_span(view, t);
            s <= tail_start + 0.1 && e >= view.duration - 0.1 && t.samples.opacity[idx] >= 0.4
        })
        .collect();
    if visible_texts.len() == 2 {
        let (a, b) = (visible_texts[0], visible_texts[1]);
        let ba = box_at(a, idx);
        let bb = box_at(b, idx);
        let ac = (ba.center().0 - view.width * 0.5).abs() < view.width * 0.08;
        let bc = (bb.center().0 - view.width * 0.5).abs() < view.width * 0.08;
        let sa = a.font_size.unwrap_or(24.0);
        let sb = b.font_size.unwrap_or(24.0);
        let big_over_small = (ba.y0 < bb.y0 && sa > sb * 1.25) || (bb.y0 < ba.y0 && sb > sa * 1.25);
        if ac && bc && big_over_small {
            return vec![
                Finding::new(
                    "template_end",
                    Severity::Warn,
                    format!(
                        "Video ends on a generic centered two-line card for the last {:.1}s.",
                        view.duration - tail_start
                    ),
                )
                .with_span(tail_start, view.duration)
                .with_fix(FixSpec::hint(
                    "Give the ending a distinct composition or resolve over motion.",
                )),
            ];
        }
    }
    Vec::new()
}

/// `story_stall`: between first and last 10%, no stretch >4s with no picture on a dark frame.
pub fn check_story_stall(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    if view.duration < 8.0 {
        return Vec::new();
    }
    let t_min = view.duration * 0.10;
    let t_max = view.duration * 0.90;
    let bg_dark = paint_colors(view.background.as_ref())
        .first()
        .and_then(|c| hex_rgba(c))
        .map(|rgb| luminance([rgb[0], rgb[1], rgb[2]]) < 0.08)
        .unwrap_or(true);
    let stall_runs = runs(view.times.len(), |i| {
        let t = view.times[i];
        if t < t_min || t > t_max || !bg_dark {
            return false;
        }
        let has_pic = view.items.iter().any(|it| {
            matches!(it.kind.as_str(), "video" | "image" | "script")
                && it.samples.opacity[i] >= 0.4
                && view.frame_share(box_at(it, i)) >= 0.15
        });
        !has_pic && !fills_at(view, i, 0.15)
    });
    if let Some(r) = longest_run(&stall_runs) {
        let (start, end, dur) = run_times(view, r);
        if dur > 4.0 {
            return vec![
                Finding::new(
                    "story_stall",
                    Severity::Warn,
                    format!(
                        "No visual picture appears on a dark frame for {:.2}s starting at {:.2}s.",
                        dur, start
                    ),
                )
                .with_span(start, end)
                .with_fix(FixSpec::hint(
                    "Bring in footage, imagery, or bold graphic motion during the middle stretch.",
                )),
            ];
        }
    }
    Vec::new()
}

/// `hook_readable`: in >=8s video, first 3s must show type >=8% of short side or clear picture (>=30% frame, unblurred) for >=1s.
pub fn check_hook_readable(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    if view.duration < 8.0 {
        return Vec::new();
    }
    let short_side = view.width.min(view.height);
    let min_type = short_side * 0.08;
    let good_runs = runs(view.times.len(), |i| {
        if view.times[i] > 3.0 {
            return false;
        }
        let has_big_type = view.items.iter().any(|it| {
            it.kind == "text"
                && it.samples.opacity[i] >= 0.5
                && it.font_size.unwrap_or(0.0) >= min_type
        });
        let has_clear_pic = view.items.iter().any(|it| {
            matches!(it.kind.as_str(), "video" | "image" | "script")
                && it.samples.opacity[i] >= 0.6
                && it.blur < 4.0
                && it.samples.blur[i] < 4.0
                && view.frame_share(box_at(it, i)) >= 0.30
        });
        let printed = letters_near(view, view.times[i]).unwrap_or(0.0) * view.height;
        has_big_type || has_clear_pic || printed >= min_type || fills_at(view, i, 0.30)
    });
    let good_dur = longest_run(&good_runs)
        .map(|r| run_times(view, r).2)
        .unwrap_or(0.0);
    if good_dur < 1.0 {
        return vec![Finding::new(
            "hook_readable",
            Severity::Warn,
            format!(
                "First 3s lack a clear visual hook (>=30% unblurred picture or >=8% title for 1s; got {:.2}s).",
                good_dur
            ),
        )
        .with_span(0.0, 3.0)
        .with_measured(format!("{:.2}s", good_dur), ">= 1.00s")
        .with_fix(FixSpec::hint(
            "Open immediately with a strong focal image/clip or bold hook title.",
        ))];
    }
    Vec::new()
}

/// `text_only_open`: in promo/ad >=8s, <=3s of first 4s show text with no picture (>=25% frame) and no logo.
pub fn check_text_only_open(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if view.duration < 8.0 {
        return Vec::new();
    }
    let is_promo = matches!(view.video_type, Some(VideoType::Promo | VideoType::Ad))
        || (view.video_type.is_none() && view.items.iter().any(|i| is_logo_item(i, ctx)));
    if !is_promo {
        return Vec::new();
    }
    let text_only_runs = runs(view.times.len(), |i| {
        if view.times[i] > 4.0 {
            return false;
        }
        let has_text = view
            .items
            .iter()
            .any(|it| it.kind == "text" && it.samples.opacity[i] >= 0.4);
        let has_pic_or_logo = view.items.iter().any(|it| {
            it.samples.opacity[i] >= 0.4
                && (is_logo_item(it, ctx)
                    || (matches!(it.kind.as_str(), "video" | "image")
                        && view.frame_share(box_at(it, i)) >= 0.25))
        });
        has_text && !has_pic_or_logo && !fills_at(view, i, 0.25)
    });
    let dur: f64 = text_only_runs
        .into_iter()
        .map(|r| run_times(view, r).2)
        .sum();
    if dur > 3.0 {
        return vec![
            Finding::new(
                "text_only_open",
                Severity::Warn,
                format!(
                    "First 4s spend {:.2}s on text alone with no footage or logo (limit 3s).",
                    dur
                ),
            )
            .with_span(0.0, 4.0)
            .with_measured(format!("{:.2}s", dur), "<= 3.00s")
            .with_fix(FixSpec::hint(
                "Introduce footage, product imagery, or logo within the first 3 seconds.",
            )),
        ];
    }
    Vec::new()
}

/// `overlay_covers_subject`: layer over footage covers >30% of marked subject for >=0.5s.
pub fn check_overlay_covers_subject(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for bg in &view.items {
        if !matches!(bg.kind.as_str(), "video" | "image") || view.is_helper_layer(bg) {
            continue;
        }
        let Some(subj) = bg.samples.subject.as_ref() else {
            continue;
        };
        for ov in &view.items {
            if ov.id == bg.id || ov.z <= bg.z || view.is_helper_layer(ov) {
                continue;
            }
            if matches!(ov.kind.as_str(), "rect" | "ellipse")
                && ov.samples.opacity.iter().all(|&o| o < 0.7)
            {
                continue;
            }
            let cov_runs = runs(view.times.len(), |i| {
                if bg.samples.opacity[i] < 0.35 || ov.samples.opacity[i] < 0.35 {
                    return false;
                }
                if view.covers_frame(ov) && ov.samples.opacity[i] < 0.85 {
                    return false;
                }
                if crate::programs::see_through(view, ov, i) {
                    return false;
                }
                let sb = Rect::new(
                    subj.x0[i] as f64,
                    subj.y0[i] as f64,
                    subj.x1[i] as f64,
                    subj.y1[i] as f64,
                );
                let sa = area(sb);
                if sa <= 0.0 {
                    return false;
                }
                // The same shot laid over itself (a treatment, a cutout, an echo) shows the subject
                // where it was.
                let shows_it = |own: Rect| area(intersection(sb, own)) / sa > 0.70;
                if ov.src.is_some()
                    && ov.src == bg.src
                    && ov.samples.subject.as_ref().is_some_and(|own| {
                        shows_it(Rect::new(
                            own.x0[i] as f64,
                            own.y0[i] as f64,
                            own.x1[i] as f64,
                            own.y1[i] as f64,
                        ))
                    })
                {
                    return false;
                }
                let ob = box_at(ov, i);
                // Two cut-outs of one clip, each of its own shot, in the clip's place.
                let under = box_at(bg, i);
                if ov.cutout_of.is_some()
                    && ov.cutout_of == bg.cutout_of
                    && (ob.x0 - under.x0).abs().max((ob.x1 - under.x1).abs()) < 2.0
                    && (ob.y0 - under.y0).abs().max((ob.y1 - under.y1).abs()) < 2.0
                {
                    return false;
                }
                // A cut-out hides only what its own figure is over.
                let hides = match &ov.samples.subject {
                    Some(own) if ov.cutout_of.is_some() => Rect::new(
                        own.x0[i] as f64,
                        own.y0[i] as f64,
                        own.x1[i] as f64,
                        own.y1[i] as f64,
                    ),
                    _ => ob,
                };
                area(intersection(sb, hides)) / sa > 0.30
            });
            if let Some(r) = longest_run(&cov_runs) {
                let (start, end, dur) = run_times(view, r);
                if dur >= 0.5 {
                    let sev = if ov.samples.opacity[r.from] >= 0.75
                        || ov.role.as_deref() == Some("caption")
                    {
                        Severity::Error
                    } else {
                        Severity::Warn
                    };
                    let mid = (r.from + r.to) / 2;
                    let sb = Rect::new(
                        subj.x0[mid] as f64,
                        subj.y0[mid] as f64,
                        subj.x1[mid] as f64,
                        subj.y1[mid] as f64,
                    );
                    let ob = box_at(ov, mid);
                    let pad = 20.0;
                    let mx = view.width * 0.06;
                    let my = view.height * 0.06;
                    let move_fix = if view.covers_frame(ov) {
                        None
                    } else {
                        let candidates = [
                            (sb.x0 - pad - ob.x1, 0.0),
                            (sb.x1 + pad - ob.x0, 0.0),
                            (0.0, sb.y0 - pad - ob.y1),
                            (0.0, sb.y1 + pad - ob.y0),
                        ];
                        let in_bounds = |dx: f64, dy: f64| {
                            let nx0 = ob.x0 + dx;
                            let ny0 = ob.y0 + dy;
                            let nx1 = ob.x1 + dx;
                            let ny1 = ob.y1 + dy;
                            nx0 >= mx
                                && ny0 >= my
                                && nx1 <= view.width - mx
                                && ny1 <= view.height - my
                        };
                        candidates
                            .into_iter()
                            .filter(|&(dx, dy)| in_bounds(dx, dy))
                            .min_by(|a, b| {
                                (a.0 * a.0 + a.1 * a.1).total_cmp(&(b.0 * b.0 + b.1 * b.1))
                            })
                            .or_else(|| {
                                let clamped = candidates.into_iter().map(|(dx, dy)| {
                                    let min_dx = mx - ob.x0;
                                    let max_dx = (view.width - mx - ob.x1).max(min_dx);
                                    let min_dy = my - ob.y0;
                                    let max_dy = (view.height - my - ob.y1).max(min_dy);
                                    (dx.clamp(min_dx, max_dx), dy.clamp(min_dy, max_dy))
                                });
                                let sa = area(sb).max(1.0);
                                clamped
                                    .filter(|&(dx, dy)| {
                                        let shifted = Rect::new(
                                            ob.x0 + dx,
                                            ob.y0 + dy,
                                            ob.x1 + dx,
                                            ob.y1 + dy,
                                        );
                                        area(intersection(sb, shifted)) / sa <= 0.25
                                    })
                                    .min_by(|a, b| {
                                        (a.0 * a.0 + a.1 * a.1).total_cmp(&(b.0 * b.0 + b.1 * b.1))
                                    })
                            })
                            .map(|(dx, dy)| FixSpec::Move {
                                item_id: ov.id.clone(),
                                dx: dx.round(),
                                dy: dy.round(),
                                auto: true,
                                why: Some(
                                    "moved overlay into negative space beside subject".to_string(),
                                ),
                            })
                    };
                    out.push(
                        Finding::new(
                            "overlay_covers_subject",
                            sev,
                            format!(
                                "{} covers more than 30% of {}'s marked subject for {:.2}s.",
                                ctx.format_item_name(Some(&ov.name)),
                                ctx.format_item_name(Some(&bg.name)),
                                dur
                            ),
                        )
                        .with_item(ov.id.clone())
                        .with_other(bg.id.clone())
                        .with_span(start, end)
                        .with_fix(move_fix.unwrap_or_else(|| {
                            FixSpec::hint(
                                "Move the overlay into negative space beside the subject.",
                            )
                        })),
                    );
                    break;
                }
            }
        }
    }
    out
}

/// `seen_before`: layout, edit structure or a GPU program repeats another project in house memory.
pub fn check_seen_before(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = seen_programs(ctx);
    out.extend(seen_layout(view, ctx));
    out
}

/// One finding a program. Other code that only looks close is a remark, not a warning.
fn seen_programs(ctx: &CheckContext<'_>) -> Vec<Finding> {
    ctx.seen_programs
        .iter()
        .map(|seen| {
            let severity = match seen.how {
                SeenProgramHow::LooksClose => Severity::Info,
                _ => Severity::Warn,
            };
            Finding::new(
                "seen_before",
                severity,
                format!(
                    "The program \"{}\" {} \"{}\" in \"{}\", one of the person's recent videos.",
                    seen.name,
                    match seen.how {
                        SeenProgramHow::LooksClose => seen.how.words().to_string(),
                        _ => format!("is {}", seen.how.words()),
                    },
                    seen.past_name,
                    seen.project
                ),
            )
            .with_item(seen.layer_id.clone())
            .with_fix(FixSpec::hint(
                "Write another one and compare: look {mode:\"variants\", layer, programs:[{code}, ...]}; keep it only when the videos are a series.",
            ))
        })
        .collect()
}

fn seen_layout(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if ctx.house.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let moments = layout_moments(view, 1.5, 16, None);
    for m in &moments {
        let ref_best = ctx
            .reference_signatures
            .iter()
            .map(|rs| layout_distance(&m.sig, rs))
            .fold(f64::INFINITY, f64::min);
        for entry in &ctx.house {
            for hm in &entry.moments {
                let d = layout_distance(&m.sig, &hm.sig);
                if d <= 0.12 && d < ref_best {
                    out.push(
                        Finding::new(
                            "seen_before",
                            Severity::Warn,
                            format!(
                                "Layout at {:.2}s closely repeats \"{}\" (distance {:.3} <= 0.12).",
                                m.t, entry.name, d
                            ),
                        )
                        .with_time(m.t)
                        .with_measured(format!("{:.3}", d), "> 0.12")
                        .with_fix(FixSpec::hint(
                            "Give this moment a fresh composition distinct from earlier projects.",
                        )),
                    );
                    return out;
                }
            }
        }
    }

    let markers: Vec<&kino_schema::Cue> = view
        .cues
        .iter()
        .filter(|c| c.kind == CueKind::Marker)
        .collect();
    let beats: Vec<&kino_schema::Cue> = view
        .cues
        .iter()
        .filter(|c| matches!(c.kind, CueKind::Beat | CueKind::Accent))
        .collect();
    if let Some(cur_struct) = structure_signature(view, &markers, &beats) {
        for entry in &ctx.house {
            if let Some(prev) = entry.structure.as_ref() {
                let cmp = structure_alike(&cur_struct, prev);
                if same_structure(&cmp) {
                    let ratio = cmp.alike.len() as f64 / cmp.compared.len().max(1) as f64;
                    out.push(
                        Finding::new(
                            "seen_before",
                            Severity::Warn,
                            format!(
                                "Edit structure closely repeats \"{}\" ({:.0}% part match).",
                                entry.name,
                                ratio * 100.0
                            ),
                        )
                        .with_fix(FixSpec::hint(
                            "Vary the pacing and structural devices from prior projects.",
                        )),
                    );
                    break;
                }
            }
        }
    }
    out
}

/// `type_seen`: typography look matches one of kino's last 3 projects (same face & 4 of 5 parts).
pub fn check_type_seen(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if ctx.house.is_empty() {
        return Vec::new();
    }
    let Some(sig) = type_signature(view, None) else {
        return Vec::new();
    };
    for entry in ctx.house.iter().take(3) {
        if let Some(prev) = entry.r#type.as_ref()
            && same_type(&sig, prev)
        {
            let matched = type_alike(&sig, prev);
            return vec![Finding::new(
                    "type_seen",
                    Severity::Warn,
                    format!(
                        "Type look ({} {}) matches recent project \"{}\" on {} of 5 attributes ({}).",
                        sig.family,
                        sig.weight,
                        entry.name,
                        matched.len(),
                        matched.join(", ")
                    ),
                )
                .with_fix(FixSpec::hint(
                    "Pick a fresh typeface, weight, case, or reveal treatment, or waive citing the reference.",
                ))];
        }
    }
    Vec::new()
}

/// `ending_seen`: ending (last 15% or end beat) repeats a house memory layout (distance <= 0.12).
pub fn check_ending_seen(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if ctx.house.is_empty() {
        return Vec::new();
    }
    let end_start = view.duration * 0.85;
    let moments = layout_moments(view, 1.0, 16, None);
    for m in &moments {
        if m.t < end_start {
            continue;
        }
        for entry in &ctx.house {
            for hm in &entry.moments {
                let d = layout_distance(&m.sig, &hm.sig);
                if d <= 0.12 {
                    return vec![
                        Finding::new(
                            "ending_seen",
                            Severity::Warn,
                            format!(
                                "Ending layout at {:.2}s closely repeats \"{}\" (distance {:.3}).",
                                m.t, entry.name, d
                            ),
                        )
                        .with_time(m.t)
                        .with_measured(format!("{:.3}", d), "> 0.12")
                        .with_fix(FixSpec::hint("Design a distinct closing composition.")),
                    ];
                }
            }
        }
    }
    Vec::new()
}

/// `reference_kinds`: each on-screen kind shown by >=2 labeled references at >=2 moments appears in the edit.
pub fn check_reference_kinds(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if ctx.seen_refs.len() < 2 {
        return Vec::new();
    }
    let mut ref_kind_counts: HashMap<String, usize> = HashMap::new();
    for r in &ctx.seen_refs {
        let mut per_ref: HashMap<&str, usize> = HashMap::new();
        for m in &r.seen {
            for k in &m.kinds {
                *per_ref.entry(k.as_str()).or_insert(0) += 1;
            }
        }
        for (k, c) in per_ref {
            if c >= 2 {
                *ref_kind_counts.entry(k.to_string()).or_insert(0) += 1;
            }
        }
    }
    let required: Vec<String> = ref_kind_counts
        .into_iter()
        .filter(|(_, n)| *n >= 2)
        .map(|(k, _)| k)
        .collect();
    if required.is_empty() {
        return Vec::new();
    }

    let mut present: HashSet<&str> = HashSet::new();
    if !view.reading_texts().is_empty() {
        present.insert("type");
    }
    if view
        .items
        .iter()
        .any(|i| matches!(i.kind.as_str(), "rect" | "ellipse" | "path") || i.drawn.is_some())
    {
        present.insert("overlay");
        present.insert("made");
    }
    if view
        .items
        .iter()
        .any(|i| i.mask_id.is_some() || i.cutout_of.is_some())
    {
        present.insert("composite");
    }
    if view
        .effects
        .iter()
        .any(|e| e.effect == "color-grade" || e.effect == "lut")
    {
        present.insert("color");
    }
    if ctx.speech.iter().any(|s| {
        s.transcript
            .as_ref()
            .map(|t| t.has_speech())
            .unwrap_or(false)
    }) {
        present.insert("spoken");
    }

    required
        .into_iter()
        .filter(|k| !present.contains(k.as_str()))
        .map(|k| {
            Finding::new(
                "reference_kinds",
                Severity::Info,
                format!(
                    "Saved references frequently use \"{}\" moments, which are absent from this edit.",
                    k
                ),
            )
            .with_fix(FixSpec::hint(format!(
                "Consider adding a \"{k}\" moment to match your reference feel."
            )))
        })
        .collect()
}

/// `reference_closeness`: no 6-shot run matching a saved reference's exact shot-length sequence.
pub fn check_reference_closeness(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let refs = if !ctx.close_refs.is_empty() {
        &ctx.close_refs
    } else {
        &ctx.references
    };
    if refs.is_empty() {
        return Vec::new();
    }
    let cut_times = view.cuts();
    let mut lens: Vec<f64> = Vec::new();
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
    let tol = (1.0 / view.fps).max(0.04);
    for r in refs {
        let Some(fp) = r.fingerprint.as_ref() else {
            continue;
        };
        if fp.shot_lengths.len() < 6 {
            continue;
        }
        for i in 0..=(lens.len() - 6) {
            for j in 0..=(fp.shot_lengths.len() - 6) {
                let scale = lens[i] / fp.shot_lengths[j].max(0.01);
                if !(0.5..=2.0).contains(&scale) {
                    continue;
                }
                let matched =
                    (0..6).all(|k| (lens[i + k] - fp.shot_lengths[j + k] * scale).abs() <= tol);
                if matched {
                    return vec![Finding::new(
                        "reference_closeness",
                        Severity::Warn,
                        format!("A 6-shot timing run closely copies reference \"{}\".", r.id),
                    )
                    .with_fix(FixSpec::hint(
                        "Vary shot durations so the edit takes inspiration rather than copying the cut rhythm verbatim.",
                    ))];
                }
            }
        }
    }
    Vec::new()
}

/// `shape_guess`: video aspect matches most footage files unless brief `plays_on` was explicitly chosen by user.
pub fn check_shape_guess(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if ctx.plays_on_by_you || ctx.media_sizes.is_empty() {
        return Vec::new();
    }
    let video_shape = if (view.width - view.height).abs() < 4.0 {
        "square"
    } else if view.width > view.height {
        "landscape"
    } else {
        "portrait"
    };
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut total = 0usize;
    for item in &view.items {
        if !matches!(item.kind.as_str(), "video" | "image") {
            continue;
        }
        let Some(src) = item.src.as_deref() else {
            continue;
        };
        let Some(sz) = ctx.media_sizes.get(src) else {
            continue;
        };
        let sh = if (sz.width - sz.height).abs() < 4.0 {
            "square"
        } else if sz.width > sz.height {
            "landscape"
        } else {
            "portrait"
        };
        *counts.entry(sh).or_insert(0) += 1;
        total += 1;
    }
    if total == 0 {
        return Vec::new();
    }
    let dominant = counts.into_iter().max_by_key(|&(_, c)| c).unwrap();
    if dominant.0 != video_shape && dominant.1 * 2 > total {
        return vec![
            Finding::new(
                "shape_guess",
                Severity::Warn,
                format!(
                    "Scene is {} ({:.0}x{:.0}) while most footage ({}/{}) is {}.",
                    video_shape, view.width, view.height, dominant.1, total, dominant.0
                ),
            )
            .with_measured(video_shape, dominant.0)
            .with_fix(FixSpec::hint(
                "Match canvas aspect to the footage or confirm plays_on with the user.",
            )),
        ];
    }
    Vec::new()
}

/// `ask_unmet`: when user searched a subject (`ctx.origin_subject`), a shot must be marked `shows:<word>`.
pub fn check_ask_unmet(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let Some(subject) = ctx.origin_subject.as_deref() else {
        return Vec::new();
    };
    let word = subject.trim().to_ascii_lowercase();
    if word.is_empty() {
        return Vec::new();
    }
    let marked = view.scene.layers.iter().any(|l| {
        l.extra
            .get("subject")
            .and_then(|v| v.get("label").or_else(|| v.get("shows")))
            .and_then(|v| v.as_str())
            .map(|s| s.to_ascii_lowercase().contains(&word))
            .unwrap_or(false)
    });
    if !marked {
        return vec![Finding::new(
            "ask_unmet",
            Severity::Warn,
            format!(
                "No shot is marked as showing \"{}\" (use mark_subject after looking at the footage).",
                word
            ),
        )
        .with_fix(FixSpec::hint(format!(
            "Inspect the footage with look and call mark_subject with label \"shows:{word}\"."
        )))];
    }
    Vec::new()
}

/// `request_unmet`: check quoted phrases and explicit user asks ("music", "captions", "logo", "no X") against the scene.
pub fn check_request_unmet(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if ctx.asks.is_empty() && ctx.notes_text.is_empty() {
        return Vec::new();
    }
    let all_text: String = view
        .reading_texts()
        .into_iter()
        .filter_map(|t| t.text.as_deref())
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    let has_music = !view.audio_layers.is_empty();
    let has_logo = view.items.iter().any(|i| is_logo_item(i, ctx));
    let has_captions = view
        .items
        .iter()
        .any(|i| i.kind == "text" && i.role.as_deref() == Some("caption"));

    let mut out = Vec::new();
    for ask in &ctx.asks {
        let lower = ask.text.to_ascii_lowercase();
        let mut rest = ask.text.as_str();
        while let Some(i1) = rest.find('"') {
            let after = &rest[i1 + 1..];
            let Some(i2) = after.find('"') else {
                break;
            };
            let phrase = after[..i2].trim();
            if phrase.len() >= 3 && !all_text.contains(&phrase.to_ascii_lowercase()) {
                out.push(
                    Finding::new(
                        "request_unmet",
                        Severity::Warn,
                        format!("Requested text \"{}\" does not appear on screen.", phrase),
                    )
                    .with_fix(FixSpec::hint(format!("Add \"{phrase}\" on screen."))),
                );
            }
            rest = &after[i2 + 1..];
        }
        if lower.contains("no music") && has_music {
            out.push(Finding::new(
                "request_unmet",
                Severity::Warn,
                "User requested no music, but an audio layer is present.",
            ));
        } else if (lower.contains("with music") || lower.contains("add music")) && !has_music {
            out.push(Finding::new(
                "request_unmet",
                Severity::Warn,
                "User requested music, but no audio track is in the scene.",
            ));
        }
        if lower.contains("no captions") && has_captions {
            out.push(Finding::new(
                "request_unmet",
                Severity::Warn,
                "User requested no captions, but caption layers are present.",
            ));
        }
        if lower.contains("no logo") && has_logo {
            out.push(Finding::new(
                "request_unmet",
                Severity::Warn,
                "User requested no logo, but a logo layer is present.",
            ));
        }
    }
    out
}
