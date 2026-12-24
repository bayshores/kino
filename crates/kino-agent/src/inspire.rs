//! Reference inspiration (`inspire`).
//!
//! Strictly respects `svc.config().no_outside` (`KINO_NO_OUTSIDE=1`): when offline mode is
//! enabled, zero external network requests or remote `yt-dlp` probes are executed; instead,
//! local cached references under `<data_dir>/inspire/` are returned with a clear offline note.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::AgentService;
use crate::types::{AgentError, CallerContext, ToolResponse};

const ALLOWED_LICENSES: [&str; 12] = [
    "cc0",
    "cc0 1.0",
    "public domain",
    "pd",
    "cc-by",
    "cc by",
    "cc-by 4.0",
    "cc-by-sa",
    "cc by-sa",
    "pexels",
    "pixabay",
    "unsplash",
];

const ATTRIBUTION_LICENSES: [&str; 4] = ["cc-by", "cc by", "cc-by 4.0", "cc-by-sa"];

const REJECTED_MARKERS: [&str; 6] = [
    "all rights reserved",
    "non-commercial",
    "by-nc",
    "no-derivatives",
    "by-nd",
    "editorial only",
];

/// Generic low-effort / template / compilation / talking-head title markers (no third-party editor names).
const SLOP_TITLE_MARKERS: [&str; 34] = [
    "free template",
    "template download",
    "edit template",
    "free preset",
    "preset pack",
    "transition pack",
    "tutorial",
    "how to edit",
    "how to make",
    "step by step",
    "no copyright",
    "royalty free",
    "green screen",
    "1 hour",
    "10 hours",
    "looped",
    "seamless loop",
    "slideshow",
    "stock footage",
    "free overlay",
    "shorts compilation",
    "full livestream",
    "reaction",
    "reacts to",
    "unboxing",
    "first impressions",
    "podcast",
    "interview",
    "walkthrough",
    "screen recording",
    "top 10",
    "tier list",
    "full keynote",
    "explained",
];

/// Title signals for real launch films, trailers, reels, and motion-design craft edits.
const CRAFT_TITLE_MARKERS: [&str; 8] = [
    "trailer",
    "teaser",
    "launch film",
    "title sequence",
    "showreel",
    "commercial",
    "motion design",
    "introducing",
];

/// Generic low-effort maker / aggregator channel markers.
const SLOP_MAKER_MARKERS: [&str; 8] = [
    "free templates",
    "no copyright",
    "royalty free",
    "stock footage",
    "green screen",
    "preset pack",
    "overlay pack",
    "free overlays",
];

/// Slop-vetting verdict for a candidate reference edit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlopVerdict {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub doubt: Vec<String>,
    pub richness_score: f32,
    pub static_loop: bool,
}

/// Check whether a sequence of normalized keyframe embeddings represents a static loop via
/// `kino_ml::embeddings::same_frames` (SigLIP threshold >= 0.90).
pub fn vet_static_loop_vectors(frame_vecs: &[&[f32]]) -> bool {
    kino_ml::embeddings::same_frames(frame_vecs)
}

/// Compact L2-normalized spatial RGB descriptor for a frame when local SigLIP weights are absent,
/// fed into `kino_ml::embeddings::same_frames` so static loops are still caught deterministically.
fn spatial_frame_descriptor(frame: &kino_quality::pixels::RgbaFrame) -> Vec<f32> {
    const GRID: usize = 4; // 4x4 grid x 3 RGB channels = 48 dims
    let mut vec = vec![0.0_f32; GRID * GRID * 3];
    let w = frame.width as usize;
    let h = frame.height as usize;
    if w == 0 || h == 0 || frame.pixels.len() < w * h * 4 {
        return vec;
    }
    let mut counts = [0u32; GRID * GRID];
    let step = ((w.min(h)) / 32).max(1);
    for y in (0..h).step_by(step) {
        let gy = (y * GRID / h).min(GRID - 1);
        for x in (0..w).step_by(step) {
            let gx = (x * GRID / w).min(GRID - 1);
            let cell = gy * GRID + gx;
            let at = (y * w + x) * 4;
            vec[cell * 3] += f32::from(frame.pixels[at]) / 255.0;
            vec[cell * 3 + 1] += f32::from(frame.pixels[at + 1]) / 255.0;
            vec[cell * 3 + 2] += f32::from(frame.pixels[at + 2]) / 255.0;
            counts[cell] += 1;
        }
    }
    for (cell, &n) in counts.iter().enumerate() {
        if n > 0 {
            let inv = 1.0 / n as f32;
            vec[cell * 3] *= inv;
            vec[cell * 3 + 1] *= inv;
            vec[cell * 3 + 2] *= inv;
        }
    }
    // Center around global channel mean so uniform brightness shifts do not inflate cosine.
    let mean: f32 = vec.iter().sum::<f32>() / vec.len() as f32;
    let centered: Vec<f32> = vec.iter().map(|&v| v - mean).collect();
    let has_variance = centered.iter().any(|v| v.abs() > 1e-4);
    if has_variance {
        kino_ml::embeddings::l2_normalize(&centered)
    } else {
        // Pure solid frames: keep raw normalized vector so identical solid frames match >= 0.99.
        kino_ml::embeddings::l2_normalize(&vec)
    }
}

/// Detect whether decoded reference strip frames are a static single-picture loop, using local
/// SigLIP embeddings when available and falling back to normalized spatial RGB descriptors,
/// evaluated via `kino_ml::embeddings::same_frames`.
pub(crate) fn check_frames_static_loop(frames: &[(f64, kino_quality::pixels::RgbaFrame)]) -> bool {
    if frames.len() < 4 {
        return false;
    }
    let sampled: Vec<&kino_quality::pixels::RgbaFrame> =
        if frames.len() <= kino_ml::embeddings::LOOK_KEYFRAMES {
            frames.iter().map(|(_, f)| f).collect()
        } else {
            (0..kino_ml::embeddings::LOOK_KEYFRAMES)
                .map(|i| {
                    let idx = (i * (frames.len() - 1)) / (kino_ml::embeddings::LOOK_KEYFRAMES - 1);
                    &frames[idx].1
                })
                .collect()
        };

    // Prefer local SigLIP vision embeddings when installed on this Mac.
    if let Some(paths) = kino_ml::SiglipModelPaths::discover_local() {
        let mut embedder = kino_ml::SiglipEmbedder::new(kino_ml::OnnxRuntimeManager::new(), paths);
        if embedder.is_vision_ready() {
            let mut vecs: Vec<Vec<f32>> = Vec::with_capacity(sampled.len());
            for frame in &sampled {
                if let Some(img) =
                    image::RgbaImage::from_raw(frame.width, frame.height, frame.pixels.clone())
                    && let Ok(emb) = embedder.embed_image(&image::DynamicImage::ImageRgba8(img))
                {
                    vecs.push(kino_ml::embeddings::l2_normalize(&emb));
                }
            }
            if vecs.len() >= 4 {
                let refs: Vec<&[f32]> = vecs.iter().map(Vec::as_slice).collect();
                return vet_static_loop_vectors(&refs);
            }
        }
    }

    // Fallback when SigLIP weights are absent: normalized spatial descriptors -> same_frames.
    let vecs: Vec<Vec<f32>> = sampled
        .iter()
        .map(|frame| spatial_frame_descriptor(frame))
        .collect();
    let refs: Vec<&[f32]> = vecs.iter().map(Vec::as_slice).collect();
    vet_static_loop_vectors(&refs)
}

/// Why a result reads as talk about a thing (a review, a how-to, a list of picks) rather than an
/// edit of it, by the words of its title and channel and the title's shape. A title that names
/// itself an ad or a trailer is left alone.
fn talk_about(title: &str, maker: &str) -> Option<String> {
    let words = |text: &str| -> String {
        let plain: String = text
            .to_lowercase()
            .replace(['\'', '\u{2019}'], "")
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { ' ' })
            .collect();
        format!(
            " {} ",
            plain.split_whitespace().collect::<Vec<_>>().join(" ")
        )
    };
    let (title_said, maker_said) = (words(title), words(maker));
    let found = |text: &str, list: &[&str]| {
        list.iter()
            .find(|w| text.contains(&format!(" {w} ")))
            .map(|w| (*w).to_string())
    };
    if found(
        &title_said,
        &["official", "trailer", "teaser", "commercial", "ad"],
    )
    .is_some()
    {
        return None;
    }
    const TITLE: [&str; 17] = [
        "review",
        "reviewed",
        "how to",
        "how i",
        "how a",
        "how its made",
        "must have",
        "worth it",
        "dont buy",
        "before you buy",
        "buy the",
        "i tried",
        "i tested",
        "for beginners",
        "beginner",
        "buying guide",
        "tips",
    ];
    if let Some(word) = found(&title_said, &TITLE) {
        return Some(format!("review or how-to:\"{word}\""));
    }
    const MAKER: [&str; 5] = ["reviews", "review", "tutorials", "tech tips", "how to"];
    if let Some(word) = found(&maker_said, &MAKER) {
        return Some(format!("review or how-to channel:\"{word}\""));
    }
    // The shape of a list of picks or a face-off: "7 gadgets ...", "A vs B".
    let mut first = title_said.split_whitespace();
    let counted = first
        .next()
        .is_some_and(|w| w.parse::<u32>().is_ok_and(|n| (3..=100).contains(&n)))
        && first
            .next()
            .is_some_and(|w| w.len() > 3 && w.ends_with('s'));
    if counted || title_said.contains(" vs ") {
        return Some("review or how-to: a list or face-off title".to_string());
    }
    None
}

/// Vet a reference search candidate for slop markers (template/tutorial/loop titles, aggregator
/// channels, awkward durations, and static loops) and compute a `[0.0, 1.0]` richness score.
pub fn vet_search_candidate(
    title: &str,
    maker: &str,
    duration: Option<f64>,
    static_loop: bool,
    cached_dna_richness: Option<f32>,
) -> SlopVerdict {
    let mut doubt = Vec::new();
    let t_lower = title.to_ascii_lowercase();
    let m_lower = maker.to_ascii_lowercase();

    for marker in SLOP_TITLE_MARKERS {
        if t_lower.contains(marker) {
            doubt.push(format!("title:\"{marker}\""));
            if doubt.len() >= 3 {
                break;
            }
        }
    }
    if doubt.is_empty() {
        doubt.extend(talk_about(title, maker));
    }
    if t_lower.contains("#shorts") && duration.is_some_and(|d| d < 12.0) {
        doubt.push("short-form-tag".to_string());
    }
    for marker in SLOP_MAKER_MARKERS {
        if m_lower.contains(marker) {
            doubt.push(format!("maker:\"{marker}\""));
            break;
        }
    }
    if let Some(dur) = duration
        && dur.is_finite()
    {
        if dur < 6.0 {
            doubt.push(format!("too short ({dur:.0}s)"));
        } else if dur > 600.0 {
            doubt.push(format!(
                "too long ({:.0}m, likely stream/compilation)",
                dur / 60.0
            ));
        } else if dur > 300.0 {
            doubt.push(format!("long ({:.1}m)", dur / 60.0));
        }
    }
    if static_loop {
        doubt.push("same frames (static loop)".to_string());
    }

    let base_richness = match cached_dna_richness {
        Some(r) if r.is_finite() => r.clamp(0.0, 1.0),
        _ => {
            let mut score = 0.55_f32;
            if let Some(dur) = duration {
                if (20.0..=95.0).contains(&dur) {
                    score += 0.24;
                } else if (15.0..=120.0).contains(&dur) {
                    score += 0.20;
                } else if (8.0..=240.0).contains(&dur) {
                    score += 0.08;
                }
            }
            if title.split_whitespace().count() >= 3 && !maker.eq_ignore_ascii_case("unknown") {
                score += 0.08;
            }
            if doubt.is_empty() && CRAFT_TITLE_MARKERS.iter().any(|m| t_lower.contains(m)) {
                score += 0.08;
            }
            score.clamp(0.0, 0.96)
        }
    };
    let penalty = (doubt.len() as f32) * 0.25;
    let mut richness = (base_richness - penalty).clamp(0.0, 1.0);
    if static_loop {
        richness = richness.min(0.15);
    }
    richness = (richness * 100.0).round() / 100.0;

    SlopVerdict {
        doubt,
        richness_score: richness,
        static_loop,
    }
}

/// Novelty evaluation of a candidate `RefDna` against the last 15-20 `HouseMemory` projects.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RefNovelty {
    pub score: f32,
    pub label: &'static str,
    pub closest_project: Option<String>,
}

/// Score how novel `dna` is compared to the newest `window` (15-20) `HouseMemory` projects across
/// `DnaStyleVector` distance, `world_polarity`, and pacing density (`cuts_per_10s`).
/// Higher score (`0.0..=1.0`) means fresher / farther from recent projects.
pub(crate) fn score_ref_novelty(
    dna: &kino_schema::dna::RefDna,
    house: &[kino_store::HouseMemoryRecord],
    window: usize,
) -> RefNovelty {
    let recent = crate::direction_lock::sort_house_newest_first(house);
    if recent.is_empty() {
        return RefNovelty {
            score: 1.0,
            label: "fresh",
            closest_project: None,
        };
    }
    let ref_pol = dna.grade.polarity.as_str();
    let ref_cuts = if dna.arc.is_empty() {
        dna.style_vec.cuts_per_10s
    } else {
        dna.arc.iter().map(|a| a.cuts_per_10s).sum::<f32>() / dna.arc.len() as f32
    };

    let mut max_repulsion = 0.0_f32;
    let mut closest: Option<String> = None;
    for (rank, rec) in recent.into_iter().take(window).enumerate() {
        let fp = rec.fingerprint();
        let mut w_sum = 0.0_f32;
        let mut d_sum = 0.0_f32;

        if let Some(prev_vec) = fp.dna_style_vec {
            let dna_d = (dna.style_vec.distance(&prev_vec) / 0.45).clamp(0.0, 1.0);
            d_sum += 0.55 * dna_d;
            w_sum += 0.55;
        }
        if let Some(prev_pol) = fp.world_polarity.as_deref() {
            let pol_d = if prev_pol.eq_ignore_ascii_case(ref_pol) {
                0.0
            } else {
                1.0
            };
            d_sum += 0.25 * pol_d;
            w_sum += 0.25;
        }
        let prev_cuts = if !fp.phrase_pacing_curve.is_empty() {
            Some(fp.phrase_pacing_curve.iter().sum::<f32>() / fp.phrase_pacing_curve.len() as f32)
        } else {
            fp.dna_style_vec
                .map(|v| v.cuts_per_10s)
                .filter(|c| *c > 0.0)
        };
        if let Some(pc) = prev_cuts
            && ref_cuts > 0.0
        {
            let pace_d = ((ref_cuts - pc).abs() / 10.0).clamp(0.0, 1.0);
            d_sum += 0.20 * pace_d;
            w_sum += 0.20;
        }
        if w_sum <= 0.0 {
            continue;
        }
        let dist = (d_sum / w_sum).clamp(0.0, 1.0);
        let decay = 0.90_f32.powi(rank as i32);
        let repulsion = (1.0 - dist).max(0.0) * decay;
        if repulsion > max_repulsion {
            max_repulsion = repulsion;
            closest = Some(rec.name.clone());
        }
    }
    let score = (((1.0 - max_repulsion).clamp(0.0, 1.0)) * 100.0).round() / 100.0;
    let label = if score >= 0.65 {
        "fresh"
    } else if score >= 0.35 {
        "varied"
    } else {
        "similar"
    };
    RefNovelty {
        score,
        label,
        closest_project: if label == "similar" { closest } else { None },
    }
}

/// Annotate and sort search results with slop `doubt:` flags and `richnessScore`, ranking clean
/// craft edits ahead of low-effort templates or static loops.
#[cfg(test)]
pub(crate) fn vet_and_rank_search_results(data_dir: &Path, results: &mut [Value]) {
    vet_and_rank_search_results_with_house(data_dir, &[], results);
}

/// Same as [`vet_and_rank_search_results`], adding Active Novelty Repulsion against recent
/// `HouseMemory` projects when candidates have cached `RefDna`.
pub(crate) fn vet_and_rank_search_results_with_house(
    data_dir: &Path,
    house: &[kino_store::HouseMemoryRecord],
    results: &mut [Value],
) {
    let mut scored: Vec<(bool, f32, usize)> = Vec::with_capacity(results.len());
    for (idx, item) in results.iter_mut().enumerate() {
        let id = item.get("id").and_then(Value::as_str).unwrap_or("");
        let title = item.get("title").and_then(Value::as_str).unwrap_or("");
        let maker = item
            .get("maker")
            .or_else(|| item.get("channel"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let duration = item.get("duration").and_then(Value::as_f64);

        let record = crate::references::read_record(data_dir, id);
        let dna = record
            .as_ref()
            .and_then(|r| crate::ref_dna::load_cached_ref_dna_for_record(data_dir, r))
            .or_else(|| {
                let path = kino_store::dna_cache::ref_dna_path(data_dir, id).ok()?;
                let bytes = fs::read(path).ok()?;
                let d: kino_schema::dna::RefDna = serde_json::from_slice(&bytes).ok()?;
                (d.version == kino_schema::dna::REF_DNA_VERSION && d.ref_id == id).then_some(d)
            });
        let static_loop = record
            .as_ref()
            .filter(|r| r.strips.len() >= 4)
            .is_some_and(|r| {
                let frames = crate::ref_dna::decode_strip_midframes(&r.strips);
                check_frames_static_loop(&frames)
            });

        let verdict = vet_search_candidate(
            title,
            maker,
            duration,
            static_loop,
            dna.as_ref().map(|d| d.richness_score),
        );
        let novelty = if !house.is_empty() {
            dna.as_ref()
                .map(|d| score_ref_novelty(d, house, crate::render::RECENT_HOUSE_RECALL_WINDOW))
        } else {
            None
        };
        if let Some(map) = item.as_object_mut() {
            map.insert("richnessScore".to_string(), json!(verdict.richness_score));
            if let Some(ref nov) = novelty {
                map.insert("noveltyScore".to_string(), json!(nov.score));
                map.insert("novelty".to_string(), json!(nov.label));
                if let Some(ref closest) = nov.closest_project {
                    map.insert("closestHouseProject".to_string(), json!(closest));
                }
            }
            if !verdict.doubt.is_empty() {
                map.insert("doubt".to_string(), json!(verdict.doubt));
            }
            if verdict.static_loop {
                map.insert("staticLoop".to_string(), json!(true));
            }
        }
        let effective_score = match novelty {
            Some(ref nov) => verdict.richness_score * (0.45 + 0.55 * nov.score),
            None => verdict.richness_score,
        };
        scored.push((verdict.doubt.is_empty(), effective_score, idx));
    }
    // Sort clean candidates first, then highest novelty-adjusted richness, preserving original rank on ties.
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.total_cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    let reordered: Vec<Value> = scored
        .into_iter()
        .map(|(_, _, i)| results[i].clone())
        .collect();
    for (dst, src) in results.iter_mut().zip(reordered) {
        *dst = src;
    }
}

/// `950`, `12K`, `3.7M`.
fn short_count(n: f64) -> String {
    match n {
        n if n >= 9_950_000.0 => format!("{:.0}M", n / 1e6),
        n if n >= 999_500.0 => format!("{:.1}M", n / 1e6),
        n if n >= 1_000.0 => format!("{:.0}K", n / 1e3),
        n => format!("{n:.0}"),
    }
}

/// Format vetted search candidates into compact text lines (< 2,000 tokens for up to 10 results).
pub(crate) fn format_vetted_search_lines(results: &[Value]) -> String {
    let mut lines = Vec::with_capacity(results.len());
    for item in results.iter().take(10) {
        let id = item.get("id").and_then(Value::as_str).unwrap_or("?");
        let text = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or_default();
        let named = crate::ref_names::name_by(text("title"), text("maker"));
        let views = item
            .get("views")
            .and_then(Value::as_f64)
            .map(|n| format!(", {} views", short_count(n)))
            .unwrap_or_default();
        let dur = item
            .get("duration")
            .and_then(Value::as_f64)
            .map(|d| format!("{:.0}s", d))
            .unwrap_or_else(|| "?s".to_string());
        let richness = item
            .get("richnessScore")
            .and_then(Value::as_f64)
            .unwrap_or(0.5);
        let novelty_part = match (
            item.get("noveltyScore").and_then(Value::as_f64),
            item.get("novelty").and_then(Value::as_str),
        ) {
            (Some(ns), Some(nl)) => {
                if let Some(closest) = item.get("closestHouseProject").and_then(Value::as_str) {
                    let short: String = closest.chars().take(18).collect();
                    format!(", novelty {ns:.2} {nl}:{short}")
                } else {
                    format!(", novelty {ns:.2} {nl}")
                }
            }
            _ => String::new(),
        };
        let doubt = item
            .get("doubt")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .filter(|s| !s.is_empty());
        let flag = doubt.map(|d| format!(" | doubt: {d}")).unwrap_or_default();
        lines.push(format!(
            "- {id} {named} ({dur}{views}) [richness {richness:.2}{novelty_part}]{flag}"
        ));
    }
    lines.join("\n")
}

/// Outcome of license vetting for candidate stock or archive footage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LicenseVerdict {
    pub allowed: bool,
    pub normalized: String,
    pub attribution_required: bool,
    pub reason: String,
}

/// Vet a license string for safe commercial and derivative use in kino videos.
pub fn vet_license(license: &str) -> LicenseVerdict {
    let trimmed = license.trim();
    if trimmed.is_empty() {
        return LicenseVerdict {
            allowed: false,
            normalized: "unknown".to_string(),
            attribution_required: true,
            reason: "Missing license metadata; only vetted CC0, Public Domain, CC-BY, or stock-free licenses are accepted.".to_string(),
        };
    }

    let lower = trimmed.to_ascii_lowercase();
    for bad in REJECTED_MARKERS {
        if lower.contains(bad) {
            return LicenseVerdict {
                allowed: false,
                normalized: lower,
                attribution_required: true,
                reason: format!("Rejected license \"{trimmed}\" ({bad} restricts reuse)."),
            };
        }
    }

    for ok in ALLOWED_LICENSES {
        if lower == ok || lower.starts_with(ok) || lower.contains(ok) {
            let attribution_required = ATTRIBUTION_LICENSES.iter().any(|a| lower.contains(a));
            return LicenseVerdict {
                allowed: true,
                normalized: ok.to_string(),
                attribution_required,
                reason: if attribution_required {
                    format!("Allowed with attribution ({trimmed}).")
                } else {
                    format!("Allowed without attribution ({trimmed}).")
                },
            };
        }
    }

    LicenseVerdict {
        allowed: false,
        normalized: lower,
        attribution_required: true,
        reason: format!("Unrecognized license \"{trimmed}\"; refusing unverified media."),
    }
}

/// Extract a canonical `yt:<11-char>` reference ID from a raw ID or YouTube URL.
pub fn extract_ref_id(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if let Some(rest) = trimmed.strip_prefix("yt:")
        && is_yt_id(rest)
    {
        return Some(format!("yt:{rest}"));
    }
    if is_yt_id(trimmed) {
        return Some(format!("yt:{trimmed}"));
    }
    if let Ok(parsed) = url::Url::parse(trimmed) {
        let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
        if host.contains("youtu.be") {
            if let Some(seg) = parsed.path_segments().and_then(|mut s| s.next())
                && is_yt_id(seg)
            {
                return Some(format!("yt:{seg}"));
            }
        } else if host.contains("youtube.com") {
            for (k, v) in parsed.query_pairs() {
                if k == "v" && is_yt_id(&v) {
                    return Some(format!("yt:{v}"));
                }
            }
            let segs: Vec<&str> = parsed
                .path_segments()
                .map(|s| s.collect())
                .unwrap_or_default();
            if segs.len() >= 2 && matches!(segs[0], "shorts" | "embed") && is_yt_id(segs[1]) {
                return Some(format!("yt:{}", segs[1]));
            }
        }
    }
    None
}

fn is_yt_id(s: &str) -> bool {
    s.len() == 11
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn inspire_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("inspire")
}

/// Read locally cached reference items under `<data_dir>/inspire/refs.json`.
pub fn list_cached_refs(data_dir: &Path) -> Vec<Value> {
    let path = inspire_dir(data_dir).join("refs.json");
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<Value>>(&text).unwrap_or_default()
}

/// One writer of refs.json at a time (a call and a background replay ask).
fn cache_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Changes one cached reference in place; nothing when it is not cached.
pub(crate) fn update_cached_ref(
    data_dir: &Path,
    id: &str,
    change: impl FnOnce(&mut serde_json::Map<String, Value>),
) {
    let _lock = cache_lock();
    let mut items = list_cached_refs(data_dir);
    let Some(entry) = items
        .iter_mut()
        .find(|i| i.get("id").and_then(Value::as_str) == Some(id))
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    change(entry);
    if let Ok(bytes) = serde_json::to_vec_pretty(&items) {
        let _ = fs::write(inspire_dir(data_dir).join("refs.json"), bytes);
    }
}

fn save_cached_ref(data_dir: &Path, entry: Value) {
    let dir = inspire_dir(data_dir);
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let _lock = cache_lock();
    let path = dir.join("refs.json");
    let mut items = list_cached_refs(data_dir);
    let new_id = entry.get("id").and_then(Value::as_str).unwrap_or("");
    items.retain(|i| i.get("id").and_then(Value::as_str) != Some(new_id));
    items.push(entry);
    if items.len() > 64 {
        let drop_n = items.len() - 64;
        items.drain(0..drop_n);
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(&items) {
        let _ = fs::write(path, bytes);
    }
}

/// Probe whether `yt-dlp` is installed locally (never touches network).
pub fn probe_ytdlp_available() -> Option<String> {
    let bin = std::env::var("KINO_YTDLP").unwrap_or_else(|_| "yt-dlp".to_string());
    let output = Command::new(bin).arg("--version").output().ok()?;
    if output.status.success() {
        let ver = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !ver.is_empty() {
            return Some(ver);
        }
    }
    None
}

/// Parse newline-delimited JSON rows printed by `yt-dlp --dump-json --flat-playlist`.
pub fn parse_ytdlp_search_lines(stdout: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(row) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let Some(raw_id) = row.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !is_yt_id(raw_id) {
            continue;
        }
        let title = row
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Untitled");
        let channel = row
            .get("channel")
            .or_else(|| row.get("uploader"))
            .and_then(Value::as_str)
            .unwrap_or("Unknown");
        let duration = row.get("duration").and_then(Value::as_f64);
        let views = row.get("view_count").and_then(Value::as_u64);
        let mut found = json!({
            "id": format!("yt:{raw_id}"),
            "title": title,
            "maker": channel,
            "duration": duration,
            "url": format!("https://www.youtube.com/watch?v={raw_id}"),
            "source": "youtube",
        });
        if let Some(views) = views {
            found["views"] = json!(views);
        }
        // A page read carries the most replayed graph (`parseVideoInfo`); a search row has none.
        if let Some(replay) = crate::ref_replay::read_replay(row.get("heatmap")) {
            found["replay"] = serde_json::to_value(replay).unwrap_or(Value::Null);
        }
        out.push(found);
    }
    out
}

/// Where a turn keeps the references its inspire calls found (`AgentTurn.extra`).
pub const TURN_FOUND_KEY: &str = "inspire";
/// Searches kept on one turn, and references kept per search.
const TURN_SEARCHES_KEPT: usize = 4;
const FOUND_REFS_KEPT: usize = 6;

/// What one inspire call found, to keep on the turn: `{query, refs:[{id,title,maker,duration}]}`.
/// `None` for anything else (saving, a plain list of the cache, other topics, errors).
pub fn found_entry(input: &Value, data: &Value) -> Option<Value> {
    if data.get("topic").and_then(Value::as_str) != Some("inspire") {
        return None;
    }
    let text = |key: &str| {
        input
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let query = text("search")
        .or_else(|| text("query"))
        .or_else(|| text("name"))
        .or_else(|| text("ref"))
        .or_else(|| text("url"))?;
    if query.starts_with("save ") || query.starts_with("unsave ") {
        return None;
    }
    // A sounds search lists its sound effects under `results`.
    let refs: Vec<Value> = match (data.get("refs"), data.get("ref"), data.get("results")) {
        (Some(Value::Array(list)), _, _) => list.clone(),
        (_, Some(one), _) if one.is_object() => vec![one.clone()],
        (_, _, Some(Value::Array(list))) => list.clone(),
        _ => Vec::new(),
    };
    let refs: Vec<Value> = refs
        .iter()
        .filter_map(|r| {
            let id = r.get("id").and_then(Value::as_str)?;
            let mut kept = json!({
                "id": id,
                "title": r.get("title").and_then(Value::as_str).unwrap_or(id),
                "maker": r.get("maker").or_else(|| r.get("channel")).and_then(Value::as_str),
                "duration": r.get("duration").and_then(Value::as_f64),
            });
            if r.get("kind").and_then(Value::as_str) == Some("sound") {
                kept["sound"] = json!(true);
            }
            Some(kept)
        })
        .take(FOUND_REFS_KEPT)
        .collect();
    if refs.is_empty() {
        return None;
    }
    let query: String = query.chars().take(80).collect();
    Some(json!({ "query": query, "refs": refs }))
}

/// For found sound effects (the app's Studying chips): per id, whether it is measured (so the
/// person can mark it use or no) and their mark on it (`Some(true)` use, `Some(false)` no in
/// `project`).
/// Reads the taste file and one record per id. Blocking.
pub fn sound_marks(
    data_dir: &std::path::Path,
    project: &str,
    ids: &[String],
) -> Vec<(bool, Option<bool>)> {
    if ids.is_empty() {
        return Vec::new();
    }
    let taste = crate::sound_rank::read_taste(data_dir, project);
    let marked = |list: &[Value], id: &str| list.iter().any(|e| e["id"].as_str() == Some(id));
    ids.iter()
        .map(|id| {
            let measured = crate::inspire_sounds::read_sound(data_dir, id)
                .is_some_and(|record| record.sound.is_some());
            let mark = if marked(&taste.liked, id) {
                Some(true)
            } else if marked(&taste.rejected, id) {
                Some(false)
            } else {
                None
            };
            (measured, mark)
        })
        .collect()
}

/// Keeps `found` on the turn, newest last, at most `TURN_SEARCHES_KEPT` searches.
pub fn remember_found(turn: &mut kino_store::AgentTurn, found: Value) {
    let list = turn
        .extra
        .entry(TURN_FOUND_KEY.to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    if !list.is_array() {
        *list = Value::Array(Vec::new());
    }
    if let Some(items) = list.as_array_mut() {
        let query = found.get("query").cloned();
        items.retain(|item| item.get("query") != query.as_ref());
        items.push(found);
        if items.len() > TURN_SEARCHES_KEPT {
            let drop = items.len() - TURN_SEARCHES_KEPT;
            items.drain(..drop);
        }
    }
}

/// Searches and reads kept for the compare step (the original's refSearches and read).
const SEARCHES_KEPT: usize = 8;
const READS_KEPT: usize = 20;

/// What an agent's inspire call keeps for the compare step (order.rs compare_step), as the
/// original stores it: a search's `{n, query, kind, ids}` in `refSearches` (newest 8; a sounds
/// search goes to `soundSearches`, inspire_sounds.rs), or the one reference it read in `read` (newest 20). Saves, lists and
/// failed calls keep nothing. Runs inside the call's one bookkeeping write.
pub fn keep_for_compare(state: &mut kino_store::AgentState, input: &Value, data: &Value) {
    if data.get("topic").and_then(Value::as_str) != Some("inspire") {
        return;
    }
    let text = |key: &str| {
        input
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    if let Some(target) = text("name").or_else(|| text("ref")).or_else(|| text("url")) {
        if target.starts_with("save ") || target.starts_with("unsave ") {
            return;
        }
        let id = data["ref"]["id"]
            .as_str()
            .map(String::from)
            .or_else(|| extract_ref_id(target));
        let Some(id) = id else { return };
        let read = state
            .extra
            .entry("read".to_string())
            .or_insert_with(|| json!([]));
        if !read.is_array() {
            *read = json!([]);
        }
        if let Some(list) = read.as_array_mut() {
            list.retain(|one| one.as_str() != Some(id.as_str()));
            list.push(json!(id));
            let over = list.len().saturating_sub(READS_KEPT);
            list.drain(..over);
        }
        return;
    }
    let Some(query) = text("search").or_else(|| text("query")) else {
        return;
    };
    let kind = text("kind").unwrap_or("videos");
    if kind == "sounds" {
        crate::inspire_sounds::keep_search(state, query, data);
        return;
    }
    let n = crate::inspire_sounds::next_search(state);
    let ids: Vec<Value> = data["refs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| r["id"].as_str().map(|id| json!(id)))
        .collect();
    let searches = state
        .extra
        .entry("refSearches".to_string())
        .or_insert_with(|| json!([]));
    if !searches.is_array() {
        *searches = json!([]);
    }
    if let Some(list) = searches.as_array_mut() {
        list.push(json!({ "n": n, "query": query, "kind": kind, "ids": ids }));
        let over = list.len().saturating_sub(SEARCHES_KEPT);
        list.drain(..over);
    }
}

pub(crate) fn is_offline(svc: &AgentService) -> bool {
    svc.config().no_outside || std::env::var("KINO_NO_OUTSIDE").ok().as_deref() == Some("1")
}

/// The most replayed lines of a cached reference (`replayLines`), beside what kino measured of it
/// (its kept record's cuts and heard sound), or none without a graph.
fn replay_lines_of(data_dir: &Path, entry: &Value) -> Vec<String> {
    let Some(replay) = crate::ref_replay::kept_replay(entry) else {
        return Vec::new();
    };
    let id = entry.get("id").and_then(Value::as_str).unwrap_or("");
    let record = crate::references::read_record(data_dir, id).filter(|r| r.duration > 0.0);
    let measured = record.as_ref().map(|record| crate::ref_replay::Measured {
        seconds: record.duration,
        cuts: record.cuts.as_deref().unwrap_or(&[]),
        heard: record.heard.as_ref(),
    });
    let duration = entry.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
    crate::ref_replay::replay_lines(Some(&replay), duration, measured.as_ref())
}

async fn house_for_inspire(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Vec<kino_store::HouseMemoryRecord> {
    if let Ok(project_id) = crate::call_target::need_project(svc, input, caller) {
        let name = svc
            .store()
            .get_project_readonly(&project_id)
            .await
            .ok()
            .flatten()
            .map(|e| e.document.name.clone());
        svc.house().others(&project_id, name.as_deref())
    } else {
        svc.house().others("", None)
    }
}

/// Handle `library { topic: "inspire", ... }` requests.
pub async fn handle_inspire(
    svc: &AgentService,
    caller: &CallerContext,
    input: &Value,
    search: &str,
) -> Result<ToolResponse, AgentError> {
    let data_dir = &svc.config().data_dir;
    let target = input
        .get("name")
        .or_else(|| input.get("ref"))
        .or_else(|| input.get("url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    // Saving to a project (references.rs): `save <ref> [as <key>]` and `unsave <ref>`.
    if let Some(name) = target
        && (name.starts_with("save ") || name.starts_with("unsave "))
    {
        return Box::pin(crate::references::handle_save(svc, caller, input, name)).await;
    }
    // Sound effects found on YouTube (inspire_sounds.rs): `sounds <n>`, a found sound's id, and a
    // search with kind "sounds".
    if let Some(rest) = target.and_then(|name| name.strip_prefix("sounds"))
        && (rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        return crate::inspire_sounds::ranked(svc, caller, input, rest).await;
    }
    if let Some(name) = target
        && crate::inspire_sounds::is_found_sound(data_dir, name)
    {
        return crate::inspire_sounds::read(svc, name).await;
    }
    let kind = input.get("kind").filter(|kind| !kind.is_null());
    if let Some(kind) = kind
        && !kind
            .as_str()
            .is_some_and(|kind| crate::inspire_sounds::KINDS.contains(&kind))
    {
        return Err(crate::inspire_sounds::bad_kind(kind));
    }
    if target.is_none()
        && !search.trim().is_empty()
        && kind.and_then(Value::as_str) == Some("sounds")
    {
        return crate::inspire_sounds::search(svc, caller, input, search).await;
    }
    // The other verbs (inspire_verbs.rs): seen, measure, cancel, forget, use, no.
    if let Some((verb, rest)) = target.and_then(crate::inspire_verbs::verb_of) {
        return Box::pin(crate::inspire_verbs::handle_verb(
            svc, caller, input, &verb, &rest,
        ))
        .await;
    }
    let mut cached = list_cached_refs(data_dir);
    let house = house_for_inspire(svc, input, caller).await;

    // Listing cached references when no query/target is provided.
    if search.trim().is_empty() && target.is_none() {
        let ytdlp = probe_ytdlp_available();
        let offline = is_offline(svc);
        if !cached.is_empty() && !house.is_empty() {
            vet_and_rank_search_results_with_house(data_dir, &house, &mut cached);
        }
        let text = if cached.is_empty() {
            format!(
                "No saved inspiration references yet (offline={}, yt-dlp={}).",
                offline,
                ytdlp.as_deref().unwrap_or("missing")
            )
        } else {
            let lines: Vec<String> = cached
                .iter()
                .take(15)
                .map(|r| {
                    let id = r.get("id").and_then(Value::as_str).unwrap_or("?");
                    let text = |key: &str| r.get(key).and_then(Value::as_str).unwrap_or_default();
                    let title = crate::ref_names::name_by(text("title"), text("maker"));
                    let nov = match (
                        r.get("noveltyScore").and_then(Value::as_f64),
                        r.get("novelty").and_then(Value::as_str),
                    ) {
                        (Some(s), Some(l)) => format!(" [novelty {s:.2} {l}]"),
                        _ => String::new(),
                    };
                    format!("- {id}: {title}{nov}")
                })
                .collect();
            format!(
                "{} found reference(s), any search:\n{}",
                cached.len(),
                lines.join("\n")
            )
        };
        // The project's numbered searches first, for forget and sounds <n> (projectText).
        let mut searches = Vec::new();
        let mut text = text;
        if let Ok(project_id) = crate::call_target::need_project(svc, input, caller) {
            let state = svc.agent_state().read(&project_id).await?;
            // What this video saved, apart from what searches found.
            let saved = crate::references::saved_refs(&state).saved;
            if !saved.is_empty() {
                let names = saved.iter().map(|id| {
                    let name = crate::references::read_record(data_dir, id)
                        .map(|r| crate::ref_names::name_by(&r.title, &r.channel))
                        .unwrap_or_else(|| "not studied yet".to_string());
                    format!("\n- {id}: {name}")
                });
                text = format!("saved for this video:{}\n{text}", names.collect::<String>());
            }
            let line = crate::inspire_verbs::searches_line(&state);
            if !line.is_empty() {
                text = format!("{line}\n{text}");
            }
            searches = crate::inspire_verbs::project_searches(&state);
        }
        return Ok(ToolResponse::ok(
            json!({
                "topic": "inspire",
                "offline": offline,
                "ytDlpVersion": ytdlp,
                "refs": cached,
                "searches": searches,
            }),
            text,
        ));
    }

    // Check cache first for a direct ref lookup.
    if let Some(raw_target) = target {
        let wanted_id = extract_ref_id(raw_target).unwrap_or_else(|| raw_target.to_string());
        if let Some(hit) = cached
            .iter()
            .find(|r| r.get("id").and_then(Value::as_str) == Some(wanted_id.as_str()))
        {
            // Its most replayed graph, asked once (`reference(id, {replay: true})`).
            let ytdlp = (!is_offline(svc))
                .then(|| crate::ref_fetch::ytdlp_command(svc.config().ytdlp.as_deref()));
            crate::ref_replay::fill_replay(data_dir, hit, ytdlp).await;
            let hit = list_cached_refs(data_dir)
                .into_iter()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(wanted_id.as_str()))
                .unwrap_or_else(|| hit.clone());
            let title = hit
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or(&wanted_id);
            let maker = hit.get("maker").and_then(Value::as_str).unwrap_or("");
            let duration = hit.get("duration").and_then(Value::as_f64);
            let record = crate::references::read_record(data_dir, &wanted_id);
            let cached_dna = record
                .as_ref()
                .and_then(|r| crate::ref_dna::load_cached_ref_dna_for_record(data_dir, r));
            let static_loop = record
                .as_ref()
                .filter(|r| r.strips.len() >= 4)
                .is_some_and(|r| {
                    let frames = crate::ref_dna::decode_strip_midframes(&r.strips);
                    check_frames_static_loop(&frames)
                });
            let verdict = vet_search_candidate(
                title,
                maker,
                duration,
                static_loop,
                cached_dna.as_ref().map(|d| d.richness_score),
            );
            let mut text = format!(
                "Cached reference {wanted_id}: {} [richness {:.2}]",
                crate::ref_names::name_by(title, maker),
                verdict.richness_score
            );
            if !verdict.doubt.is_empty() {
                text.push_str(&format!("\ndoubt: {}", verdict.doubt.join(", ")));
            }
            for line in replay_lines_of(data_dir, &hit) {
                text.push('\n');
                text.push_str(&line);
            }
            // The data keeps the reference, not the graph's 100 numbers.
            let mut short = hit.clone();
            if let Some(map) = short.as_object_mut() {
                map.remove("replay");
                map.insert("richnessScore".to_string(), json!(verdict.richness_score));
                if !verdict.doubt.is_empty() {
                    map.insert("doubt".to_string(), json!(verdict.doubt));
                }
            }
            let mut resp_data = json!({
                "topic": "inspire",
                "cached": true,
                "ref": short,
            });
            if let Some(dna) = cached_dna.as_ref() {
                let (dna_text, dna_json) =
                    crate::ref_dna::format_compact_dna_summary_with_record(dna, record.as_ref());
                text.push('\n');
                text.push_str(&dna_text);
                resp_data["dna"] = dna_json;
                if !house.is_empty() {
                    let nov =
                        score_ref_novelty(dna, &house, crate::render::RECENT_HOUSE_RECALL_WINDOW);
                    text.push_str(&format!("\nnovelty: {:.2} ({})", nov.score, nov.label));
                    resp_data["noveltyScore"] = json!(nov.score);
                    resp_data["novelty"] = json!(nov.label);
                }
            }
            return Ok(ToolResponse::ok(resp_data, text));
        }
        // Direct lookup of a local studied reference (`file:<hash>`) with cached RefDna.
        if let Some(record) = crate::references::read_record(data_dir, &wanted_id) {
            let cached_dna = crate::ref_dna::load_cached_ref_dna_for_record(data_dir, &record);
            let mut text = format!(
                "Studied reference {}: {} ({:.1}s, {} shots)",
                record.id,
                crate::ref_names::name_by(&record.title, &record.channel),
                record.duration,
                record.shots
            );
            let mut resp_data = json!({
                "topic": "inspire",
                "cached": true,
                "ref": {
                    "id": record.id,
                    "title": record.title,
                    "maker": record.channel,
                    "duration": record.duration,
                },
            });
            if let Some(dna) = cached_dna.as_ref() {
                let (dna_text, dna_json) =
                    crate::ref_dna::format_compact_dna_summary_with_record(dna, Some(&record));
                text.push('\n');
                text.push_str(&dna_text);
                resp_data["dna"] = dna_json;
                if !house.is_empty() {
                    let nov =
                        score_ref_novelty(dna, &house, crate::render::RECENT_HOUSE_RECALL_WINDOW);
                    text.push_str(&format!("\nnovelty: {:.2} ({})", nov.score, nov.label));
                    resp_data["noveltyScore"] = json!(nov.score);
                    resp_data["novelty"] = json!(nov.label);
                }
            }
            return Ok(ToolResponse::ok(resp_data, text));
        }
    }

    if is_offline(svc) {
        let q_lower = search.to_ascii_lowercase();
        let mut matches: Vec<Value> = cached
            .into_iter()
            .filter(|r| {
                q_lower.is_empty()
                    || r.get("title")
                        .and_then(Value::as_str)
                        .is_some_and(|t| t.to_ascii_lowercase().contains(&q_lower))
            })
            .collect();
        vet_and_rank_search_results_with_house(data_dir, &house, &mut matches);
        if !q_lower.is_empty() {
            crate::ref_fit::rank(data_dir, search, &mut matches);
        }
        let text = if matches.is_empty() {
            "Offline mode (no_outside=1): external reference lookup is disabled and no local cache entry matched."
                .to_string()
        } else {
            format!(
                "Offline mode (no_outside=1): returning {} cached reference match(es):\n{}",
                matches.len(),
                format_vetted_search_lines(&matches)
            )
        };
        return Ok(ToolResponse::ok(
            json!({
                "topic": "inspire",
                "offline": true,
                "cached": true,
                "refs": matches,
            }),
            text,
        ));
    }

    let Some(ytdlp_ver) = probe_ytdlp_available() else {
        return Ok(ToolResponse::error(
            "tool_missing",
            "yt-dlp is not installed on PATH; install yt-dlp to probe online references.",
        ));
    };

    let bin = std::env::var("KINO_YTDLP").unwrap_or_else(|_| "yt-dlp".to_string());
    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(5)
        .clamp(1, 10);

    let args: Vec<String> = if let Some(raw_target) = target {
        let ref_url = if let Some(id) = extract_ref_id(raw_target) {
            format!(
                "https://www.youtube.com/watch?v={}",
                id.trim_start_matches("yt:")
            )
        } else {
            raw_target.to_string()
        };
        vec![
            "--dump-json".to_string(),
            "--no-playlist".to_string(),
            "--skip-download".to_string(),
            ref_url,
        ]
    } else {
        let q = search.trim().chars().take(120).collect::<String>();
        vec![
            "--dump-json".to_string(),
            "--flat-playlist".to_string(),
            "--skip-download".to_string(),
            // More than are listed, as the best of them is seldom the site's first.
            format!("ytsearch{}:{q}", crate::ref_fit::ASKED),
        ]
    };

    let output = tokio::task::spawn_blocking(move || {
        Command::new(bin)
            .args(crate::ref_fetch::PRIVATE_ARGS)
            .args(&args)
            .output()
    })
    .await
    .map_err(|e| AgentError::Internal(format!("yt-dlp join error: {e}")))?
    .map_err(AgentError::Io)?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Ok(ToolResponse::error(
            "probe_failed",
            format!("yt-dlp probe failed: {}", stderr.trim()),
        ));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut results = parse_ytdlp_search_lines(&stdout);
    let found = results.len();
    vet_and_rank_search_results_with_house(data_dir, &house, &mut results);
    if target.is_none() {
        crate::ref_fit::rank(data_dir, search, &mut results);
        results.truncate(limit as usize);
    }
    let mut replay = Vec::new();
    for item in &mut results {
        let mut with_ts = item.clone();
        if let Some(map) = with_ts.as_object_mut() {
            // What this search said of it is worked out again on each read.
            for said in [
                "richnessScore",
                "noveltyScore",
                "novelty",
                "closestHouseProject",
                "doubt",
                "staticLoop",
            ] {
                map.remove(said);
            }
            map.insert("cachedAt".to_string(), json!(Utc::now().to_rfc3339()));
            // A page read of one video asked for its graph too (`add` sets replayAt).
            if target.is_some() {
                map.insert("replayAt".to_string(), json!(Utc::now().to_rfc3339()));
                replay.extend(replay_lines_of(data_dir, &with_ts));
            }
        }
        save_cached_ref(data_dir, with_ts);
        if let Some(map) = item.as_object_mut() {
            map.remove("replay");
        }
    }

    let count = match found > results.len() {
        true => format!("{} of {found}", results.len()),
        false => results.len().to_string(),
    };
    let mut text = format!(
        "Found {count} reference(s) via yt-dlp {ytdlp_ver}:\n{}",
        format_vetted_search_lines(&results)
    );
    let edits = (results.iter())
        .filter(|row| crate::ref_fit::is_edit(row))
        .filter(|row| row["doubt"].as_array().is_none_or(Vec::is_empty))
        .count();
    let few_edits = target.is_none() && edits < 2;
    if few_edits {
        let few = if edits == 0 { "None" } else { "Only 1" };
        text.push_str(&format!("\n{few} is titled as an edit: also search the words people title edits with (\"<subject> edit\", \"trailer\", \"launch film\")."));
    }
    for line in replay {
        text.push('\n');
        text.push_str(&line);
    }
    // The call that saves two of them, while the project still needs references.
    let next = match crate::call_target::need_project(svc, input, caller) {
        Ok(project_id) if target.is_none() => {
            let state = svc.agent_state().read(&project_id).await?;
            let saved = crate::references::saved_refs(&state).saved;
            let ids: Vec<String> = results
                .iter()
                .filter(|one| one["doubt"].as_array().is_none_or(Vec::is_empty))
                .filter_map(|one| one["id"].as_str().map(String::from))
                .filter(|id| !saved.contains(id))
                .take(crate::references::REFERENCES_WANTED.saturating_sub(saved.len()))
                .collect();
            (!ids.is_empty() && !state.extra.contains_key("firstBuild"))
                .then(|| format!("library {}", crate::references::save_input(&ids)))
        }
        _ => None,
    };
    let mut answer = ToolResponse::ok(
        json!({
            "topic": "inspire",
            "offline": false,
            "ytDlpVersion": ytdlp_ver,
            "refs": results,
        }),
        text,
    );
    let plainer = few_edits.then(|| crate::ref_fit::plainer(search)).flatten();
    if let (Some(_), Some(plainer)) = (&next, plainer) {
        // What is listed is likely no edit: search again before saving any.
        let again = json!({ "topic": "inspire", "search": plainer });
        answer = answer.with_next(format!("library {again}"));
    } else if let Some(next) = next {
        answer
            .text
            .push_str("\nSave the 2 that fit this edit in one call, before the first build.");
        answer = answer.with_next(next);
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_keep_what_inspire_searches_found() {
        let data = json!({ "topic": "inspire", "refs": [
            { "id": "yt:aaaaaaaaaaa", "title": "Phone launch", "maker": "Studio", "duration": 31.0 },
            { "title": "no id" },
        ]});
        let found = found_entry(&json!({ "search": "phone ad" }), &data).expect("found");
        assert_eq!(found["query"], "phone ad");
        assert_eq!(found["refs"].as_array().map(Vec::len), Some(1));
        assert_eq!(found["refs"][0]["maker"], "Studio");
        assert!(found["refs"][0].get("sound").is_none());
        // Saving, plain cache lists and other topics are not searches.
        let save = json!({ "name": "save yt:aaaaaaaaaaa", "take": "cuts" });
        assert!(found_entry(&save, &data).is_none());
        assert!(found_entry(&json!({}), &data).is_none());
        assert!(found_entry(&json!({ "search": "x" }), &json!({ "topic": "footage" })).is_none());
        // A sounds search keeps its sound effects, marked as sounds.
        let sounds = json!({ "topic": "inspire", "search": 1, "kind": "sounds", "results": [
            { "id": "yt:bbbbbbbbbbb", "title": "Whoosh", "channel": "SFX", "duration": 2.0, "kind": "sound" },
        ]});
        let found = found_entry(&json!({ "search": "whoosh", "kind": "sounds" }), &sounds);
        let found = found.expect("found sounds");
        assert_eq!(found["refs"][0]["sound"], true);
        assert_eq!(found["refs"][0]["maker"], "SFX");

        let mut turn: kino_store::AgentTurn = serde_json::from_value(json!({
            "id": "T1", "startedAt": "2026-01-01T00:00:00Z", "lastCallAt": "2026-01-01T00:00:00Z",
        }))
        .expect("turn");
        for n in 0..6 {
            let mut each = found.clone();
            each["query"] = json!(format!("q{n}"));
            remember_found(&mut turn, each);
        }
        remember_found(&mut turn, json!({ "query": "q3", "refs": [] }));
        let kept = turn.extra[TURN_FOUND_KEY].as_array().expect("kept");
        let queries: Vec<&str> = kept.iter().filter_map(|k| k["query"].as_str()).collect();
        assert_eq!(queries, ["q2", "q4", "q5", "q3"]);
    }

    #[test]
    fn slop_vetting_flags_static_loops_and_low_effort_titles_and_keeps_replies_compact() {
        // 1. Static loop detection via kino_ml::embeddings::same_frames.
        let v_same = kino_ml::embeddings::l2_normalize(&[1.0, 0.2, -0.3, 0.4]);
        let same_set: Vec<&[f32]> = vec![&v_same, &v_same, &v_same, &v_same];
        assert!(vet_static_loop_vectors(&same_set));

        let v1 = kino_ml::embeddings::l2_normalize(&[1.0, 0.0, 0.0, 0.0]);
        let v2 = kino_ml::embeddings::l2_normalize(&[0.0, 1.0, 0.0, 0.0]);
        let v3 = kino_ml::embeddings::l2_normalize(&[0.0, 0.0, 1.0, 0.0]);
        let v4 = kino_ml::embeddings::l2_normalize(&[0.0, 0.0, 0.0, 1.0]);
        assert!(!vet_static_loop_vectors(&[&v1, &v2, &v3, &v4]));

        // Frame-level fallback catches repeated static images while passing varied frames.
        let flat = kino_quality::pixels::RgbaFrame {
            width: 32,
            height: 18,
            pixels: vec![120u8; 32 * 18 * 4],
            cover: None,
            script_issues: Vec::new(),
        };
        assert!(check_frames_static_loop(&[
            (0.5, flat.clone()),
            (1.5, flat.clone()),
            (2.5, flat.clone()),
            (3.5, flat),
        ]));

        // 2. Title/maker/duration slop flags + richness ranking.
        let slop = vet_search_candidate(
            "FREE TEMPLATE Download 1 Hour Seamless Loop",
            "Free Templates Hub",
            Some(3600.0),
            true,
            None,
        );
        assert!(slop.static_loop);
        assert!(slop.doubt.iter().any(|d| d.contains("same frames")));
        assert!(slop.doubt.iter().any(|d| d.contains("free template")));
        assert!(slop.richness_score <= 0.15, "slop={slop:?}");

        let clean = vet_search_candidate(
            "Linear Release Film 2026",
            "Design Studio",
            Some(52.0),
            false,
            None,
        );
        assert!(clean.doubt.is_empty(), "clean={clean:?}");
        assert!(clean.richness_score >= 0.75, "clean={clean:?}");

        // 3. Ranking puts clean high-richness candidates before slop, and stays < 2,000 tokens.
        let tmp = std::env::temp_dir().join(format!("kino-inspire-vet-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let mut results: Vec<Value> = (0..10)
            .map(|i| {
                if i == 0 {
                    json!({
                        "id": "yt:slop0000001",
                        "title": "Free Template Tutorial How To Edit Step By Step",
                        "maker": "No Copyright Packs",
                        "duration": 900.0,
                    })
                } else {
                    json!({
                        "id": format!("yt:good00000{i:02}"),
                        "title": format!("Product Launch Film Cut #{i}"),
                        "maker": "Motion Atelier",
                        "duration": 45.0,
                    })
                }
            })
            .collect();
        vet_and_rank_search_results(&tmp, &mut results);
        assert_eq!(results[9]["id"], "yt:slop0000001");
        assert!(
            results[9]["doubt"]
                .as_array()
                .is_some_and(|a| !a.is_empty())
        );
        assert!(results[0].get("doubt").is_none());
        // Reviews and how-to videos are doubted by their words or shape; an ad that says how is not.
        for title in [
            "Ocean Projector Light Honest Review",
            "I'll Save You Time Buy the iPhone Air",
            "Must have A1 beginner 3d print upgrades",
            "How a Lightning McQueen Die-Cast Car is Made",
        ] {
            let doubt = vet_search_candidate(title, "Some Channel", Some(45.0), false, None).doubt;
            assert!(!doubt.is_empty(), "{title}");
        }
        for title in [
            "IKEA Lamp commercial",
            "How to Train Your Dragon - Official Trailer",
        ] {
            let doubt = vet_search_candidate(title, "Studio", Some(45.0), false, None).doubt;
            assert!(doubt.is_empty(), "{title}: {doubt:?}");
        }

        let text = format_vetted_search_lines(&results);
        let approx_tokens = (text.len() + serde_json::to_string(&results).unwrap().len()) / 4;
        assert!(
            approx_tokens < 2_000,
            "10-result inspire reply exceeded 2,000-token budget: ~{approx_tokens} tokens"
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn active_novelty_repulsion_penalizes_recent_house_clusters_and_promotes_fresh_ref_dna() {
        let tmp = std::env::temp_dir().join(format!("kino-inspire-nov-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();

        let make_dna = |ref_id: &str, dark: bool, cuts: f32, richness: f32| {
            let mut dna = kino_schema::dna::RefDna {
                ref_id: ref_id.to_string(),
                duration_s: 42.0,
                fps: 24.0,
                arc: vec![kino_schema::dna::ActDna {
                    role: kino_schema::dna::ActRole::Drop,
                    start_frac: 0.0,
                    end_frac: 1.0,
                    cuts_per_10s: cuts,
                    shot_len_p10: if dark { 1.4 } else { 0.4 },
                    shot_len_p50: if dark { 2.4 } else { 0.8 },
                    shot_len_p90: if dark { 3.8 } else { 1.6 },
                    motion_energy: if dark { 0.25 } else { 0.85 },
                    graphic_ratio: if dark { 0.15 } else { 0.65 },
                    loudness_lufs: -12.0,
                }],
                grade: kino_schema::dna::GradeDna {
                    midtones: kino_schema::dna::OklabBand::new(
                        if dark { 0.18 } else { 0.84 },
                        if dark { -0.01 } else { 0.08 },
                        if dark { -0.02 } else { 0.10 },
                    ),
                    chroma: if dark { 0.05 } else { 0.22 },
                    contrast_s: if dark { 0.72 } else { 0.42 },
                    polarity: if dark {
                        kino_schema::dna::GradePolarity::Dark
                    } else {
                        kino_schema::dna::GradePolarity::Light
                    },
                    ..kino_schema::dna::GradeDna::default()
                },
                sound: kino_schema::dna::SoundDna {
                    bpm: if dark { 90.0 } else { 136.0 },
                    beat_lock_ratio: if dark { 0.45 } else { 0.90 },
                    ..kino_schema::dna::SoundDna::default()
                },
                richness_score: richness,
                ..kino_schema::dna::RefDna::default()
            };
            dna.refresh_style_vec();
            dna
        };

        let dark_dna = make_dna("yt:darkref0001", true, 4.0, 0.90);
        let light_dna = make_dna("yt:lightref001", false, 13.0, 0.82);

        // Persist cached RefDna for both candidates (and minimal reference records via write_record).
        let save_rec_and_dna = |id: &str, dna: &kino_schema::dna::RefDna| {
            let rec_dir = tmp.join("inspire").join("records");
            fs::create_dir_all(&rec_dir).unwrap();
            let rec = json!({
                "id": id,
                "title": id,
                "channel": "Studio",
                "duration": 42.0,
                "shots": 12,
                "strips": [],
            });
            let safe_id = id.replace(':', "-");
            fs::write(
                rec_dir.join(format!("{safe_id}.json")),
                serde_json::to_vec(&rec).unwrap(),
            )
            .unwrap();
            kino_store::save_ref_dna(&tmp, dna).expect("save ref dna");
        };
        save_rec_and_dna("yt:darkref0001", &dark_dna);
        save_rec_and_dna("yt:lightref001", &light_dna);

        // Recent house memory has a dark slow project closely matching dark_dna.
        let mut prev = kino_store::HouseMemoryRecord {
            project_id: "recent-dark".to_string(),
            name: "Recent Dark SaaS".to_string(),
            family: "recent dark saas".to_string(),
            rev: 1,
            sig_version: 2,
            saved_at: "2026-12-19T20:00:00Z".to_string(),
            moments: Vec::new(),
            struct_version: None,
            structure: None,
            type_version: None,
            type_sig: None,
            extra: Default::default(),
        };
        prev.set_fingerprint(&kino_store::agent_state::HouseFingerprint {
            world_polarity: Some("dark".to_string()),
            phrase_pacing_curve: vec![4.0, 4.0, 4.0, 4.0],
            dna_style_vec: Some(dark_dna.style_vec),
            ..kino_store::agent_state::HouseFingerprint::default()
        });

        let mut results = vec![
            json!({
                "id": "yt:darkref0001",
                "title": "Moody Dark Product Reveal",
                "maker": "Atelier Dark",
                "duration": 42.0,
            }),
            json!({
                "id": "yt:lightref001",
                "title": "Sunlit Kinetic Launch Film",
                "maker": "Atelier Light",
                "duration": 42.0,
            }),
        ];
        vet_and_rank_search_results_with_house(&tmp, &[prev], &mut results);

        // Even though dark_dna had higher raw richness (0.90 vs 0.82), active novelty repulsion
        // promotes light_dna to #1 and marks dark_dna as "similar".
        assert_eq!(results[0]["id"], "yt:lightref001");
        assert_eq!(results[0]["novelty"], "fresh");
        assert!(results[0]["noveltyScore"].as_f64().unwrap() >= 0.70);
        assert_eq!(results[1]["id"], "yt:darkref0001");
        assert_eq!(results[1]["novelty"], "similar");
        assert!(results[1]["noveltyScore"].as_f64().unwrap() <= 0.15);

        let formatted = format_vetted_search_lines(&results);
        assert!(formatted.contains("novelty"), "{formatted}");
        assert!(formatted.contains("fresh"), "{formatted}");
        assert!(formatted.contains("similar"), "{formatted}");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn slop_vetting_flags_talking_head_and_commentary_and_boosts_real_edits() {
        let clutter_titles = [
            "Launch Film Reaction",
            "Designer Reacts To New Phone",
            "Camera Unboxing 2026",
            "My First Impressions Of Studio App",
            "Weekly Motion Podcast Episode 12",
            "Founder Interview On Design",
            "Full Product Walkthrough",
            "Raw Screen Recording Demo",
            "Top 10 UI Animations",
            "Typography Tier List",
            "Full Keynote Replay",
            "Color Grading Explained",
        ];
        for title in clutter_titles {
            let verdict = vet_search_candidate(title, "Creator Channel", Some(48.0), false, None);
            assert!(
                !verdict.doubt.is_empty(),
                "expected doubt flag for clutter title: {title}"
            );
        }

        let trailer = vet_search_candidate(
            "Introducing Arc Launch Film Trailer",
            "Design Studio",
            Some(55.0),
            false,
            None,
        );
        let reaction = vet_search_candidate(
            "Introducing Arc Launch Film Reaction",
            "Design Studio",
            Some(55.0),
            false,
            None,
        );
        let neutral = vet_search_candidate(
            "Studio Product Reveal 2026",
            "Design Studio",
            Some(180.0),
            false,
            None,
        );
        assert!(trailer.doubt.is_empty(), "{trailer:?}");
        assert!(trailer.richness_score >= 0.90, "{trailer:?}");
        assert!(
            reaction.richness_score < neutral.richness_score,
            "doubt penalty must dominate craft bonus: reaction={reaction:?} neutral={neutral:?}"
        );

        let tmp = std::env::temp_dir().join(format!("kino-inspire-rank-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let mut results = vec![
            json!({
                "id": "yt:clutter0001",
                "title": "Product Launch Film Reaction & First Impressions",
                "maker": "Commentary Hub",
                "duration": 52.0,
            }),
            json!({
                "id": "yt:clutter0002",
                "title": "Complete App Walkthrough Explained",
                "maker": "Demo Channel",
                "duration": 48.0,
            }),
            json!({
                "id": "yt:craft000001",
                "title": "Introducing Nova Title Sequence Trailer",
                "maker": "Motion Atelier",
                "duration": 50.0,
            }),
        ];
        vet_and_rank_search_results(&tmp, &mut results);
        assert_eq!(results[0]["id"], "yt:craft000001");
        assert!(results[0].get("doubt").is_none());
        assert!(
            results[1]["doubt"]
                .as_array()
                .is_some_and(|a| !a.is_empty())
        );
        assert!(
            results[2]["doubt"]
                .as_array()
                .is_some_and(|a| !a.is_empty())
        );
        let _ = fs::remove_dir_all(&tmp);
    }
}
