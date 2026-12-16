//! House memory signatures: layout signature, structure signature, and type signature.
//!
//! Ports `engine/quality/layoutSignature.js`, `structureSignature.js`, and `typeSignature.js`.

use std::collections::{BTreeMap, HashMap, HashSet};

use kino_schema::{Cue, Paint};
use serde::{Deserialize, Serialize};

use crate::check_view::{
    CheckView, ViewItem, area, box_at, hex_rgba, is_decor, is_gradient, is_text, overlap_area, sec,
};
use crate::techniques::techniques_used;
use crate::types::ReferenceFingerprint;

// ============================================================================
// 1. Layout Signature (`engine/quality/layoutSignature.js`)
// ============================================================================

pub const SIGNATURE_VERSION: u32 = 2;
const BACKDROP_SHARE: f64 = 0.6;
const MAX_LAYOUT_ITEMS: usize = 8;
const UNMATCHED_COST: f64 = 0.6;
const BACKDROP_WEIGHT: f64 = 0.3;
const ROW_GAP: f64 = 0.05;
const CENTER_TOL: f64 = 0.05;
const COLUMN_GAP: f64 = 0.05;

#[inline]
fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

#[inline]
fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn is_mono_family(family: &str) -> bool {
    let lower = family.to_ascii_lowercase();
    lower.contains("mono")
        || lower.contains("code")
        || lower.contains("courier")
        || lower.contains("menlo")
        || lower.contains("consol")
}

/// Letter-case classification of text (`"caps"`, `"lower"`, `"mixed"`, `"none"`).
pub fn case_of(text: &str) -> &'static str {
    let letters: String = text.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.is_empty() {
        return "none";
    }
    let upper = letters.to_uppercase();
    let lower = letters.to_lowercase();
    if letters == upper && letters != lower {
        "caps"
    } else if letters == lower {
        "lower"
    } else {
        "mixed"
    }
}

fn words_bucket(text: &str) -> u8 {
    let count = text.split_whitespace().count();
    match count {
        0..=1 => 0,
        2..=3 => 1,
        4..=7 => 2,
        _ => 3,
    }
}

fn shown_text(item: &ViewItem, index: usize) -> &str {
    if let (Some(texts), Some(idxs)) = (&item.texts, &item.samples.text_index)
        && let Some(&ti) = idxs.get(index)
        && ti >= 0
        && let Some(s) = texts.get(ti as usize)
    {
        return s.as_str();
    }
    item.text.as_deref().unwrap_or("")
}

/// One element entry inside a `LayoutSignature`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutSigItem {
    /// `"t"` text, `"i"` picture or logo, `"m"` inset clip.
    pub k: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub l: Option<u8>,
    pub d: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub c: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub m: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub o: Option<u8>,
}

/// Spatial layout signature of one moment (`layoutSignature.js`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LayoutSignature {
    pub backdrop: f64,
    pub items: Vec<LayoutSigItem>,
}

/// One sampled moment `{t, sig}` (`layoutMoments`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutMoment {
    pub t: f64,
    pub sig: LayoutSignature,
}

/// Coarse structural shape of a layout signature (`shapeOf`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutShape {
    pub order: String,
    pub centered: f64,
    pub logo_above: u8,
    pub mono: u8,
    pub lines: u8,
    pub footage: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub under: Option<u8>,
}

/// Computes the layout signature at scene time `t`.
pub fn layout_signature(
    view: &CheckView,
    t: f64,
    families: Option<&HashMap<String, String>>,
) -> LayoutSignature {
    let idx = view.frame_at(t);
    let frame_a = view.frame_area();
    let designed: HashSet<&str> = view
        .designed_texts()
        .into_iter()
        .map(|i| i.id.as_str())
        .collect();
    let captions = view.speech_timed();
    let cutouts: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|i| i.cutout_of.is_some() && !i.is_mask && i.samples.opacity[idx] >= 0.5)
        .collect();

    let mut backdrop = 0.0_f64;
    let mut found: Vec<(LayoutSigItem, f64)> = Vec::new();

    for item in &view.items {
        if item.is_mask || item.kind == "group" || item.samples.opacity[idx] < 0.5 {
            continue;
        }
        let rect = view.visible_box_at(item, idx);
        let share = rect.area() / frame_a;
        let inside = view.inside_share(rect);
        if share <= 0.0 || inside < 0.5 {
            continue;
        }
        let is_pic = matches!(item.kind.as_str(), "image" | "video");
        let is_logo = item.role.as_deref() == Some("logo");
        if is_pic && share * inside >= BACKDROP_SHARE {
            backdrop = backdrop.max((share * inside).min(1.0));
            continue;
        }
        let is_txt = is_text(item) && !is_decor(item);
        if !is_txt && !is_pic && !is_logo {
            continue;
        }
        let k = if is_txt {
            "t"
        } else if item.kind == "video" {
            "m"
        } else {
            "i"
        };
        let d = u8::from(
            is_logo
                || (is_txt && designed.contains(item.id.as_str()) && !captions.contains(&item.id)),
        );
        let mut entry = LayoutSigItem {
            k: k.to_string(),
            x: round3((rect.x0 + rect.x1) * 0.5 / view.width.max(1.0)),
            y: round3((rect.y0 + rect.y1) * 0.5 / view.height.max(1.0)),
            w: round3((rect.x1 - rect.x0) / view.width.max(1.0)),
            h: round3((rect.y1 - rect.y0) / view.height.max(1.0)),
            l: is_logo.then_some(1),
            d,
            r: None,
            a: None,
            c: None,
            m: None,
            n: None,
            o: None,
        };
        let mut drawn_sz = 0.0_f64;
        if is_txt {
            let value = shown_text(item, idx);
            drawn_sz = item.font_size.unwrap_or(0.0) * item.samples.scale[idx] as f64;
            let fam = families
                .and_then(|f| f.get(&item.id).map(String::as_str))
                .or(item.font_family.as_deref())
                .or_else(|| item.font.as_ref().map(|f| f.family.as_str()))
                .unwrap_or("");
            entry.a = Some(
                item.text_align
                    .clone()
                    .unwrap_or_else(|| "left".to_string()),
            );
            entry.c = Some(case_of(value).to_string());
            entry.m = Some(u8::from(is_mono_family(fam)));
            entry.n = Some(words_bucket(value));
            let under_cutout = cutouts.iter().any(|cut| {
                cut.z > item.z && overlap_area(view.visible_box_at(cut, idx), rect) > 0.0
            });
            if under_cutout {
                entry.o = Some(1);
            }
        }
        found.push((entry, drawn_sz));
    }

    found.sort_by(|a, b| (b.0.w * b.0.h).total_cmp(&(a.0.w * a.0.h)));
    found.truncate(MAX_LAYOUT_ITEMS);

    let mut sizes: Vec<i64> = found
        .iter()
        .filter(|(e, _)| e.k == "t")
        .map(|(_, sz)| sz.round() as i64)
        .collect();
    sizes.sort_by(|a, b| b.cmp(a));
    sizes.dedup();

    let items: Vec<LayoutSigItem> = found
        .into_iter()
        .map(|(mut e, sz)| {
            if e.k == "t" {
                let rank = sizes
                    .iter()
                    .position(|&s| s == sz.round() as i64)
                    .unwrap_or(2)
                    .min(2) as u8;
                e.r = Some(rank);
            }
            e
        })
        .collect();

    LayoutSignature {
        backdrop: round3(backdrop),
        items,
    }
}

/// Strips the under-cutout mark (`o`) for comparison with v1 house signatures.
pub fn without_under(sig: &LayoutSignature) -> LayoutSignature {
    if !sig.items.iter().any(|i| i.o.is_some()) {
        return sig.clone();
    }
    LayoutSignature {
        backdrop: sig.backdrop,
        items: sig
            .items
            .iter()
            .map(|i| {
                let mut copy = i.clone();
                copy.o = None;
                copy
            })
            .collect(),
    }
}

/// True when the signature contains designed type or a logo.
pub fn has_designed(sig: &LayoutSignature) -> bool {
    sig.items.iter().any(|i| i.d != 0)
}

/// Pairwise matching cost between two layout items (0 = identical, 1 = completely different).
pub fn item_cost(a: &LayoutSigItem, b: &LayoutSigItem) -> f64 {
    if a.k != b.k {
        return 1.0;
    }
    let place = 0.6 * (a.x - b.x).hypot(a.y - b.y);
    let size = ((((a.h + 0.01) / (b.h + 0.01)).ln()).abs() * 0.15
        + (((a.w + 0.01) / (b.w + 0.01)).ln()).abs() * 0.05)
        .min(0.5);
    let mut look = 0.0_f64;
    if a.k == "t" {
        if a.c != b.c {
            look += 0.1;
        }
        if a.m != b.m {
            look += 0.15;
        }
        if a.a != b.a {
            look += 0.05;
        }
        look += 0.05 * (a.r.unwrap_or(0) as f64 - b.r.unwrap_or(0) as f64).abs();
        look += 0.04 * (a.n.unwrap_or(0) as f64 - b.n.unwrap_or(0) as f64).abs();
        if a.o.unwrap_or(0) != b.o.unwrap_or(0) {
            look += 0.5;
        }
    }
    (place + size + look).min(1.0)
}

/// Greedy fine layout distance between two `LayoutSignature`s.
pub fn signature_distance(a: &LayoutSignature, b: &LayoutSignature) -> f64 {
    let backdrop = BACKDROP_WEIGHT * (a.backdrop - b.backdrop).abs();
    let count = a.items.len().max(b.items.len());
    if count == 0 {
        return round3(backdrop);
    }
    let mut pairs: Vec<(usize, usize, f64)> = Vec::with_capacity(a.items.len() * b.items.len());
    for (i, left) in a.items.iter().enumerate() {
        for (j, right) in b.items.iter().enumerate() {
            pairs.push((i, j, item_cost(left, right)));
        }
    }
    pairs.sort_by(|x, y| x.2.total_cmp(&y.2));
    let mut used_l = HashSet::new();
    let mut used_r = HashSet::new();
    let mut total = 0.0_f64;
    for (i, j, cost) in pairs {
        if used_l.contains(&i) || used_r.contains(&j) {
            continue;
        }
        used_l.insert(i);
        used_r.insert(j);
        total += cost;
    }
    total += UNMATCHED_COST * (count - a.items.len().min(b.items.len())) as f64;
    round3(total / count as f64 + backdrop)
}

/// Coarse arrangement shape of a signature (`shapeOf`).
pub fn shape_of(sig: &LayoutSignature) -> Option<LayoutShape> {
    let mut items: Vec<&LayoutSigItem> = sig.items.iter().filter(|i| i.k != "m").collect();
    items.sort_by(|a, b| a.y.total_cmp(&b.y));
    let under = items.iter().any(|i| i.k == "t" && i.o == Some(1));

    struct Row<'a> {
        y: f64,
        items: Vec<&'a LayoutSigItem>,
    }
    let mut rows: Vec<Row<'_>> = Vec::new();
    for item in &items {
        if let Some(last) = rows.last_mut()
            && item.y - last.y <= ROW_GAP
        {
            last.items.push(item);
            last.y = last.items.iter().map(|e| e.y).sum::<f64>() / last.items.len() as f64;
            continue;
        }
        rows.push(Row {
            y: item.y,
            items: vec![item],
        });
    }
    if rows.len() < if under { 1 } else { 3 } {
        return None;
    }
    for row in &rows {
        let mut parts = row.items.clone();
        parts.sort_by(|a, b| a.x.total_cmp(&b.x));
        for w in parts.windows(2) {
            let gap = (w[1].x - w[1].w * 0.5) - (w[0].x + w[0].w * 0.5);
            if gap > COLUMN_GAP {
                return None;
            }
        }
    }
    let is_picture = |item: &&LayoutSigItem| item.k != "t" || item.l == Some(1);
    let texts: Vec<&LayoutSigItem> = items
        .iter()
        .copied()
        .filter(|i| i.k == "t" && i.l != Some(1))
        .collect();
    let centered_count = rows
        .iter()
        .filter(|row| {
            let left = row
                .items
                .iter()
                .map(|i| i.x - i.w * 0.5)
                .fold(f64::INFINITY, f64::min);
            let right = row
                .items
                .iter()
                .map(|i| i.x + i.w * 0.5)
                .fold(f64::NEG_INFINITY, f64::max);
            ((left + right) * 0.5 - 0.5).abs() <= CENTER_TOL
        })
        .count();
    let centered = centered_count as f64 / rows.len() as f64;
    let first_type = texts.iter().map(|i| i.y).fold(1.0_f64, f64::min);
    let kinds: Vec<char> = rows
        .iter()
        .map(|row| {
            if row.items.iter().any(&is_picture) {
                'P'
            } else {
                'T'
            }
        })
        .collect();
    let type_rows = kinds.iter().filter(|&&k| k == 'T').count();
    let mut order = String::new();
    for (idx, &k) in kinds.iter().enumerate() {
        if idx == 0 || kinds[idx - 1] != k {
            order.push(k);
        }
    }
    Some(LayoutShape {
        order,
        centered: round3(centered),
        logo_above: u8::from(items.iter().any(|i| is_picture(i) && i.y < first_type)),
        mono: u8::from(texts.iter().any(|i| i.m == Some(1))),
        lines: match type_rows {
            0..=1 => 0,
            2 => 1,
            3..=4 => 2,
            _ => 3,
        },
        footage: u8::from(sig.backdrop >= BACKDROP_SHARE),
        under: under.then_some(1),
    })
}

fn edit_share(a: &str, b: &str) -> f64 {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=bc.len()).collect();
    for i in 1..=ac.len() {
        let mut prev = row[0];
        row[0] = i;
        for j in 1..=bc.len() {
            let kept = row[j];
            let cost = usize::from(ac[i - 1] != bc[j - 1]);
            row[j] = (row[j] + 1).min(row[j - 1] + 1).min(prev + cost);
            prev = kept;
        }
    }
    row[bc.len()] as f64 / ac.len().max(bc.len()).max(1) as f64
}

/// Distance between two coarse layout shapes (0..~1.5; 1.0 when either is `None`).
pub fn shape_distance(a: Option<&LayoutShape>, b: Option<&LayoutShape>) -> f64 {
    let (Some(a), Some(b)) = (a, b) else {
        return 1.0;
    };
    round3(
        0.3 * edit_share(&a.order, &b.order)
            + 0.3 * (a.centered - b.centered).abs()
            + 0.25 * (a.logo_above as f64 - b.logo_above as f64).abs()
            + 0.15 * (a.mono as f64 - b.mono as f64).abs()
            + 0.1 * (a.lines as f64 - b.lines as f64).abs()
            + 0.4 * (a.footage as f64 - b.footage as f64).abs()
            + 0.4 * (a.under.unwrap_or(0) as f64 - b.under.unwrap_or(0) as f64).abs(),
    )
}

/// Distance used by `seen_before`: minimum of fine `signature_distance` and coarse `shape_distance`.
pub fn layout_distance(a: &LayoutSignature, b: &LayoutSignature) -> f64 {
    signature_distance(a, b).min(shape_distance(shape_of(a).as_ref(), shape_of(b).as_ref()))
}

/// Extracts representative layout moments across the scene for house memory.
pub fn layout_moments(
    view: &CheckView,
    every: f64,
    max: usize,
    families: Option<&HashMap<String, String>>,
) -> Vec<LayoutMoment> {
    let starts = view.cuts();
    let mut times: Vec<f64> = Vec::new();
    for (i, &start) in starts.iter().enumerate() {
        let next = starts.get(i + 1).copied().unwrap_or(view.duration);
        times.push(sec((start + next) * 0.5));
    }
    let step = every.max(0.1);
    let mut t = step * 0.5;
    while t < view.duration {
        times.push(sec(t));
        t += step;
    }
    times.sort_by(f64::total_cmp);
    times.dedup_by(|a, b| (*a - *b).abs() < 1e-6);

    let mut kept: Vec<LayoutMoment> = Vec::new();
    for t in times {
        let sig = layout_signature(view, t, families);
        if !has_designed(&sig) {
            continue;
        }
        if kept
            .last()
            .is_some_and(|prev| signature_distance(&prev.sig, &sig) < 0.03)
        {
            continue;
        }
        kept.push(LayoutMoment { t, sig });
    }
    if kept.len() <= max || max == 0 {
        return kept;
    }
    (0..max)
        .map(|i| {
            let pick = ((i * (kept.len() - 1)) as f64 / (max - 1).max(1) as f64).round() as usize;
            kept[pick.min(kept.len() - 1)].clone()
        })
        .collect()
}

/// Builds a coarse layout signature from a saved reference fingerprint's persistent text boxes.
pub fn reference_signature(fp: &ReferenceFingerprint) -> Option<LayoutSignature> {
    if fp.persistent_texts.is_empty() {
        return None;
    }
    let mut heights: Vec<i64> = fp
        .persistent_texts
        .iter()
        .map(|t| (t.box_rect[3] * 1000.0).round() as i64)
        .collect();
    heights.sort_by(|a, b| b.cmp(a));
    heights.dedup();
    let items = fp
        .persistent_texts
        .iter()
        .map(|pt| {
            let [x, y, w, h] = pt.box_rect;
            let rank = heights
                .iter()
                .position(|&hv| hv == (h * 1000.0).round() as i64)
                .unwrap_or(2)
                .min(2) as u8;
            LayoutSigItem {
                k: "t".to_string(),
                x: round3(x + w * 0.5),
                y: round3(y + h * 0.5),
                w: round3(w),
                h: round3(h),
                l: None,
                d: 1,
                r: Some(rank),
                a: Some("center".to_string()),
                c: Some(case_of(&pt.text).to_string()),
                m: Some(0),
                n: Some(words_bucket(&pt.text)),
                o: None,
            }
        })
        .collect();
    Some(LayoutSignature {
        backdrop: if fp.text_on_plain.unwrap_or(0.0) >= 0.5 {
            0.0
        } else {
            1.0
        },
        items,
    })
}

// ============================================================================
// 2. Structure Signature (`engine/quality/structureSignature.js`)
// ============================================================================

pub const STRUCTURE_VERSION: u32 = 1;
pub const MIN_SHOTS: usize = 6;
const BURST_SHOT: f64 = 0.25;
const BURST_RUN: usize = 4;
const CLOSING_SHARE: f64 = 0.15;

const LOUD_EFFECTS: &[&str] = &[
    "flash",
    "shake",
    "rgb-split",
    "glitch-hit",
    "zoom-through",
    "whip-pan",
    "beat-kick",
    "speed-ramp",
    "freeze-frame",
    "light-sweep",
    "impact-frame",
    "strobe",
    "dip",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructureSection {
    pub kind: String,
    pub from: f64,
    pub rate: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructureEffect {
    pub tag: String,
    pub at: f64,
    pub w: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructureBurst {
    pub at: f64,
    pub n: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructureDrop {
    pub at: f64,
    pub cut: bool,
    pub effects: Vec<String>,
    pub hold: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructureEnding {
    pub rate: f64,
    pub effects: Vec<String>,
    pub last: String,
    pub fade: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructureTitle {
    pub at: f64,
    pub x: f64,
    pub y: f64,
    pub size: f64,
}

/// Cut-edit structure signature (`structureSignature.js`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructureSignature {
    pub sections: Vec<StructureSection>,
    pub effects: Vec<StructureEffect>,
    pub burst: Option<StructureBurst>,
    pub drop: Option<StructureDrop>,
    pub ending: StructureEnding,
    pub title: Option<StructureTitle>,
    pub colors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructureComparison {
    pub compared: Vec<String>,
    pub alike: Vec<String>,
}

pub fn part_words(parts: &[String]) -> String {
    parts
        .iter()
        .map(|p| match p.as_str() {
            "pace" => "cut rate per section",
            "drop" => "first drop",
            "burst" => "burst place",
            "effects" => "effect order",
            "ending" => "ending",
            "title" => "title place",
            "colors" => "colors",
            other => other,
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn shot_changes(view: &CheckView) -> Vec<f64> {
    let media: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|i| {
            matches!(i.kind.as_str(), "video" | "image") && !i.is_mask && view.covers_frame(i)
        })
        .collect();
    let mut found = Vec::new();
    let mut prev: Option<&str> = None;
    for idx in 0..view.times.len() {
        let top = media
            .iter()
            .copied()
            .filter(|i| i.samples.opacity[idx] >= 0.9)
            .max_by_key(|i| i.z);
        if let (Some(cur), Some(p)) = (top, prev)
            && cur.id != p
        {
            found.push(view.times[idx]);
        }
        if let Some(cur) = top {
            prev = Some(cur.id.as_str());
        }
    }
    found
}

fn last_frame_index(view: &CheckView) -> usize {
    let mut idx = view.times.len().saturating_sub(1);
    while idx > 0 && view.times[idx] >= view.duration - 1e-6 {
        idx -= 1;
    }
    idx
}

fn quantize_color(rgba: [u8; 4]) -> String {
    let q = |v: u8| ((v as f64 / 51.0).round() as u8) * 51;
    format!("#{:02x}{:02x}{:02x}", q(rgba[0]), q(rgba[1]), q(rgba[2]))
}

/// Computes the cut-edit structure signature, or `None` when fewer than `MIN_SHOTS` shots exist.
pub fn structure_signature(
    view: &CheckView,
    markers: &[&Cue],
    beats: &[&Cue],
) -> Option<StructureSignature> {
    let cuts = shot_changes(view);
    if cuts.len() + 1 < MIN_SHOTS {
        return None;
    }
    let dur = view.duration.max(1e-6);
    let share_of = |t: f64| round2(t / dur);
    let frame = 1.5 / view.fps;

    let weight_at = |t: f64| -> Option<f64> {
        beats
            .iter()
            .filter_map(|c| {
                let w = c.weight?;
                if (c.time - t).abs() <= frame {
                    Some(round2(w))
                } else {
                    None
                }
            })
            .fold(None, |best, w| Some(best.map_or(w, |b| b.max(w))))
    };

    let used = techniques_used(view);
    let mut timed: Vec<(String, f64)> = used
        .iter()
        .filter(|(tag, _)| LOUD_EFFECTS.contains(&tag.as_str()))
        .flat_map(|(tag, list)| list.iter().map(|u| (tag.clone(), u.at)))
        .collect();
    timed.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

    let effects: Vec<StructureEffect> = timed
        .iter()
        .map(|(tag, t)| StructureEffect {
            tag: tag.clone(),
            at: share_of(*t),
            w: weight_at(*t),
        })
        .collect();

    let tags_near = |from: f64, to: f64| -> Vec<String> {
        let mut tags: Vec<String> = timed
            .iter()
            .filter(|(_, t)| *t >= from && *t <= to)
            .map(|(tag, _)| tag.clone())
            .collect();
        tags.sort();
        tags.dedup();
        tags
    };

    // Burst detection
    let mut shots = vec![0.0];
    shots.extend_from_slice(&cuts);
    shots.push(view.duration);
    let lengths: Vec<f64> = shots.windows(2).map(|w| w[1] - w[0]).collect();
    let mut burst = None;
    let mut start = 0usize;
    while start < lengths.len() && burst.is_none() {
        let mut n = 0usize;
        while start + n < lengths.len() && lengths[start + n] <= BURST_SHOT + 1e-6 {
            n += 1;
        }
        if n >= BURST_RUN {
            burst = Some(StructureBurst {
                at: share_of(shots[start]),
                n,
            });
        } else {
            start += n + 1;
        }
    }

    // First drop cue
    let mut drop_cues: Vec<&Cue> = markers
        .iter()
        .copied()
        .filter(|c| c.name.starts_with("song-drop-"))
        .collect();
    drop_cues.sort_by(|a, b| a.time.total_cmp(&b.time));
    let drop = drop_cues.first().map(|dc| {
        let next_cut = cuts
            .iter()
            .copied()
            .find(|&t| t > dc.time + frame)
            .unwrap_or(view.duration);
        StructureDrop {
            at: share_of(dc.time),
            cut: cuts.iter().any(|&t| (t - dc.time).abs() <= frame),
            effects: tags_near(dc.time - 0.15, dc.time + 0.15),
            hold: sec(next_cut - dc.time),
        }
    });

    // Sections
    let mut song_markers: Vec<&Cue> = markers
        .iter()
        .copied()
        .filter(|c| c.name.starts_with("song-") && c.time > 0.05 && c.time < view.duration - 0.05)
        .collect();
    song_markers.sort_by(|a, b| a.time.total_cmp(&b.time));
    let raw_sections: Vec<(String, f64)> = if !song_markers.is_empty() {
        let mut v = vec![("start".to_string(), 0.0)];
        for c in song_markers {
            let trimmed = c.name.strip_prefix("song-").unwrap_or(&c.name);
            let kind = trimmed
                .rsplit_once('-')
                .filter(|(_, suffix)| suffix.chars().all(|ch| ch.is_ascii_digit()))
                .map_or(trimmed, |(prefix, _)| prefix);
            v.push((kind.to_string(), c.time));
        }
        v
    } else {
        (0..4)
            .map(|i| ("quarter".to_string(), i as f64 * view.duration / 4.0))
            .collect()
    };

    let rate_in = |from: f64, to: f64| -> f64 {
        if to - from <= 1e-6 {
            0.0
        } else {
            let c = cuts.iter().filter(|&&t| t >= from && t < to).count();
            round2(c as f64 / (to - from))
        }
    };

    let sections: Vec<StructureSection> = raw_sections
        .iter()
        .enumerate()
        .map(|(i, (kind, from))| {
            let end = raw_sections.get(i + 1).map_or(view.duration, |(_, t)| *t);
            StructureSection {
                kind: kind.clone(),
                from: share_of(*from),
                rate: rate_in(*from, end),
            }
        })
        .collect();

    // Ending
    let closing = view.duration * (1.0 - CLOSING_SHARE);
    let last_idx = last_frame_index(view);
    let last_kind = if view
        .reading_texts()
        .iter()
        .any(|i| i.samples.opacity[last_idx] >= 0.5)
    {
        "text"
    } else if view.items.iter().any(|i| {
        matches!(i.kind.as_str(), "video" | "image")
            && !i.is_mask
            && i.samples.opacity[last_idx] >= 0.5
    }) {
        "picture"
    } else {
        "black"
    }
    .to_string();

    let from_fade = ((view.duration - 1.0) * view.fps).round().max(0.0) as usize;
    let from_fade = from_fade.min(last_idx);
    let pic_at = |idx: usize| -> f32 {
        view.items
            .iter()
            .filter(|i| matches!(i.kind.as_str(), "video" | "image") && !i.is_mask)
            .map(|i| i.samples.opacity[idx])
            .fold(0.0_f32, f32::max)
    };
    let fade = pic_at(from_fade) >= 0.9 && pic_at(last_idx) <= 0.5;

    // First designed title
    let timed_caps = view.speech_timed();
    let title = view
        .reading_texts()
        .into_iter()
        .filter(|i| !timed_caps.contains(&i.id) && i.role.as_deref() != Some("caption"))
        .filter_map(|i| {
            i.samples
                .opacity
                .iter()
                .position(|&v| v >= 0.5)
                .map(|idx| (i, idx))
        })
        .min_by_key(|&(_, idx)| idx)
        .map(|(item, idx)| {
            let b = box_at(item, idx);
            StructureTitle {
                at: share_of(view.times[idx]),
                x: round2((b.x0 + b.x1) * 0.5 / view.width.max(1.0)),
                y: round2((b.y0 + b.y1) * 0.5 / view.height.max(1.0)),
                size: round2((b.y1 - b.y0) / view.height.max(1.0)),
            }
        });

    // Top 3 quantized colors
    let mut weights: BTreeMap<String, f64> = BTreeMap::new();
    let step = (view.fps * 0.5).round().max(1.0) as usize;
    let frame_a = view.frame_area();
    for item in &view.items {
        if item.is_mask || matches!(item.kind.as_str(), "video" | "image" | "group") {
            continue;
        }
        let Some(fill) = &item.fill else { continue };
        if is_gradient(fill) {
            continue;
        }
        let Paint::Solid(hex) = fill else { continue };
        let Some(rgba) = hex_rgba(hex) else { continue };
        if rgba[3] < 128 {
            continue;
        }
        let mut w = 0.0_f64;
        let mut idx = 0usize;
        while idx < view.times.len() {
            let b = box_at(item, idx);
            w += item.samples.opacity[idx] as f64 * area(b) / frame_a;
            idx += step;
        }
        if w > 0.0 {
            *weights.entry(quantize_color(rgba)).or_insert(0.0) += w;
        }
    }
    let mut color_vec: Vec<(String, f64)> = weights.into_iter().collect();
    color_vec.sort_by(|a, b| b.1.total_cmp(&a.1));
    let colors = color_vec.into_iter().take(3).map(|(c, _)| c).collect();

    Some(StructureSignature {
        sections,
        effects,
        burst,
        drop,
        ending: StructureEnding {
            rate: rate_in(closing, view.duration),
            effects: tags_near(closing, view.duration),
            last: last_kind,
            fade,
        },
        title,
        colors,
    })
}

fn rate_at(sections: &[StructureSection], at: f64) -> f64 {
    sections
        .iter()
        .rev()
        .find(|s| s.from <= at + 1e-6)
        .or_else(|| sections.first())
        .map_or(0.0, |s| s.rate)
}

fn near_val(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol * a.abs().max(b.abs()).max(0.2)
}

fn rates_of(sections: &[StructureSection]) -> [f64; 12] {
    let mut out = [0.0; 12];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = rate_at(sections, (i as f64 + 0.5) / 12.0);
    }
    out
}

fn is_flat_pace(sections: &[StructureSection]) -> bool {
    let rates = rates_of(sections);
    let hi = rates.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let lo = rates.iter().copied().fold(f64::INFINITY, f64::min);
    near_val(hi, lo, 0.25)
}

fn designed_ending(ending: &StructureEnding) -> bool {
    !ending.effects.is_empty() || ending.fade || ending.last != "picture"
}

fn order_share(a: &[&str], b: &[&str]) -> f64 {
    let mut table = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            table[i][j] = if a[i - 1] == b[j - 1] {
                table[i - 1][j - 1] + 1
            } else {
                table[i - 1][j].max(table[i][j - 1])
            };
        }
    }
    table[a.len()][b.len()] as f64 / a.len().max(b.len()).max(1) as f64
}

/// Compares two cut-edit structure signatures (`structureAlike`).
pub fn structure_alike(a: &StructureSignature, b: &StructureSignature) -> StructureComparison {
    let mut compared = Vec::new();
    let mut alike = Vec::new();
    let mut part = |name: &str, test: Option<bool>| {
        if let Some(ok) = test {
            compared.push(name.to_string());
            if ok {
                alike.push(name.to_string());
            }
        }
    };

    let ra = rates_of(&a.sections);
    let rb = rates_of(&b.sections);
    let pace_test = if is_flat_pace(&a.sections) && is_flat_pace(&b.sections) {
        None
    } else {
        let matching = ra
            .iter()
            .zip(rb.iter())
            .filter(|&(&x, &y)| near_val(x, y, 0.25))
            .count();
        Some(matching >= 10)
    };
    part("pace", pace_test);

    let drop_test = match (&a.drop, &b.drop) {
        (Some(da), Some(db)) if !da.effects.is_empty() || !db.effects.is_empty() => {
            Some(da.cut == db.cut && da.effects == db.effects && near_val(da.hold, db.hold, 0.3))
        }
        _ => None,
    };
    part("drop", drop_test);

    let burst_test = match (&a.burst, &b.burst) {
        (Some(ba), Some(bb)) => Some((ba.at - bb.at).abs() <= 0.06),
        _ => None,
    };
    part("burst", burst_test);

    let effects_test = if a.effects.len() >= 3 && b.effects.len() >= 3 {
        let ta: Vec<&str> = a.effects.iter().map(|e| e.tag.as_str()).collect();
        let tb: Vec<&str> = b.effects.iter().map(|e| e.tag.as_str()).collect();
        Some(order_share(&ta, &tb) >= 0.7)
    } else {
        None
    };
    part("effects", effects_test);

    let ending_test = if designed_ending(&a.ending) || designed_ending(&b.ending) {
        Some(
            a.ending.last == b.ending.last
                && a.ending.fade == b.ending.fade
                && a.ending.effects == b.ending.effects
                && near_val(a.ending.rate, b.ending.rate, 0.3),
        )
    } else {
        None
    };
    part("ending", ending_test);

    let title_test = match (&a.title, &b.title) {
        (Some(ta), Some(tb)) => Some(
            (ta.at - tb.at).abs() <= 0.05
                && (ta.x - tb.x).hypot(ta.y - tb.y) <= 0.12
                && near_val(ta.size, tb.size, 0.35),
        ),
        _ => None,
    };
    part("title", title_test);

    let colors_test = if a.colors.len() >= 2 && b.colors.len() >= 2 {
        let shared = a.colors.iter().filter(|c| b.colors.contains(c)).count();
        Some(shared >= 2)
    } else {
        None
    };
    part("colors", colors_test);

    StructureComparison { compared, alike }
}

/// True when two edits read as the same structure (`sameStructure`).
pub fn same_structure(cmp: &StructureComparison) -> bool {
    let pace_ok =
        cmp.alike.iter().any(|p| p == "pace") || !cmp.compared.iter().any(|p| p == "pace");
    pace_ok && cmp.compared.len() >= 4 && cmp.alike.len() as f64 / cmp.compared.len() as f64 >= 0.75
}

// ============================================================================
// 3. Type Signature (`engine/quality/typeSignature.js`)
// ============================================================================

pub const TYPE_VERSION: u32 = 1;
pub const TYPE_PARTS: &[&str] = &["family", "weight", "case", "size", "reveal"];

/// Type-look signature of a video (`typeSignature.js`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeSignature {
    pub family: String,
    pub weight: String,
    pub case: String,
    pub size: String,
    pub reveal: String,
}

fn weight_class(w: f64) -> &'static str {
    let v = if w > 0.0 { w } else { 400.0 };
    if v <= 300.0 {
        "light"
    } else if v <= 500.0 {
        "regular"
    } else if v <= 700.0 {
        "bold"
    } else {
        "black"
    }
}

fn size_class(share: f64) -> &'static str {
    if share < 0.045 {
        "caption"
    } else if share < 0.08 {
        "body"
    } else if share < 0.16 {
        "title"
    } else {
        "display"
    }
}

fn reveal_of(view: &CheckView, item: &ViewItem) -> String {
    let mut ins: Vec<&crate::types::ViewTween> = view
        .tweens_of(&item.id)
        .into_iter()
        .filter(|t| t.kind == "in")
        .collect();
    ins.sort_by(|a, b| a.start.total_cmp(&b.start));
    let Some(first) = ins.first() else {
        return "cut".to_string();
    };
    let has = |pred: fn(&str) -> bool| first.keys.iter().any(|k| pred(k.as_str()));
    if has(|k| k == "blur") {
        return "blur".to_string();
    }
    if first.unit != "layer" && first.spread > 0.0 {
        return format!("per-{}", first.unit);
    }
    if has(|k| k == "reveal") || (has(|k| k == "x" || k == "y") && !item.clip_ids.is_empty()) {
        return "mask".to_string();
    }
    if has(|k| k == "x" || k == "y") {
        return "slide".to_string();
    }
    if has(|k| k.starts_with("scale")) {
        return "scale".to_string();
    }
    if has(|k| k == "opacity") {
        "fade".to_string()
    } else {
        "cut".to_string()
    }
}

/// Computes the type signature of the main text in `view`, or `None` if no reading text exists.
pub fn type_signature(
    view: &CheckView,
    families: Option<&HashMap<String, String>>,
) -> Option<TypeSignature> {
    let designed = view.designed_texts();
    let pool = if !designed.is_empty() {
        designed
    } else {
        view.reading_texts()
    };
    let main = pool
        .into_iter()
        .max_by(|a, b| view.drawn_size(a).total_cmp(&view.drawn_size(b)))?;
    let family = families
        .and_then(|f| f.get(&main.id).map(String::as_str))
        .or(main.font_family.as_deref())
        .or_else(|| main.font.as_ref().map(|f| f.family.as_str()))
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let shown = if let Some(texts) = &main.texts {
        if !texts.is_empty() {
            texts.join(" ")
        } else {
            main.text.clone().unwrap_or_default()
        }
    } else {
        main.text.clone().unwrap_or_default()
    };
    let letters = case_of(&shown);
    Some(TypeSignature {
        family: if family.is_empty() {
            "unknown".to_string()
        } else {
            family
        },
        weight: weight_class(main.font_weight.unwrap_or(400.0)).to_string(),
        case: if letters == "none" {
            "mixed".to_string()
        } else {
            letters.to_string()
        },
        size: size_class(view.drawn_size(main) / view.height.max(1.0)).to_string(),
        reveal: reveal_of(view, main),
    })
}

/// Returns which parts two type signatures share (in `TYPE_PARTS` order).
pub fn type_alike(a: &TypeSignature, b: &TypeSignature) -> Vec<&'static str> {
    let mut shared = Vec::new();
    if a.family == b.family {
        shared.push("family");
    }
    if a.weight == b.weight {
        shared.push("weight");
    }
    if a.case == b.case {
        shared.push("case");
    }
    if a.size == b.size {
        shared.push("size");
    }
    if a.reveal == b.reveal {
        shared.push("reveal");
    }
    shared
}

/// True when two type looks read as one: same face and at least 4 of 5 parts match.
pub fn same_type(a: &TypeSignature, b: &TypeSignature) -> bool {
    let shared = type_alike(a, b);
    shared.contains(&"family") && shared.len() >= 4
}
