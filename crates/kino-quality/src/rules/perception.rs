//! Pure Layer-1 Tier-3 perception rules consuming pre-measured [`PerceptionFacts`].
//!
//! No Layer-3 crates (`kino-ml`, `kino-platform`) are imported here; Layer 4 collects pixel,
//! Apple Vision OCR/saliency/face, and optional local SigLIP facts and passes them in.

use crate::types::{Finding, FramePerception, OcrBox, PerceptionFacts, Severity, quote_text};

/// Minimum normalized intersection-over-focal-area before an overlay is flagged over a face.
const FACE_OCCLUSION_SHARE: f64 = 0.25;
/// Minimum normalized intersection-over-focal-area before an overlay is flagged over a salient region.
const SALIENCY_OCCLUSION_SHARE: f64 = 0.40;
/// Minimum/maximum area fraction for a saliency box to count as a specific focal subject.
const SALIENCY_MIN_AREA: f64 = 0.02;
const SALIENCY_MAX_AREA: f64 = 0.65;
/// Edge margin inside `[0, 1]` where an OCR box is considered clipped at the frame border.
const OCR_CLIP_MARGIN: f64 = 0.005;
/// Minimum normalized token/character overlap to accept an OCR box as matching expected text.
const OCR_MATCH_MIN: f64 = 0.50;
/// If matched OCR text captures less than this fraction of a long expected string, flag truncation.
const OCR_TRUNCATE_RATIO: f64 = 0.65;
/// Minimum expected normalized length before checking truncation.
const OCR_TRUNCATE_MIN_LEN: usize = 8;

/// Evaluate all pure Layer-1 perception checks against pre-measured [`PerceptionFacts`].
pub fn check_perception(facts: &PerceptionFacts) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut reported_blank = false;
    let mut reported_missing_text = std::collections::HashSet::new();
    let mut reported_clipped_text = std::collections::HashSet::new();
    let mut reported_occlusion = std::collections::HashSet::new();

    for frame in &facts.frames {
        if !reported_blank && let Some(f) = check_blank_or_corrupt(frame) {
            reported_blank = true;
            findings.push(f);
        }
        if facts.vision_ran {
            for f in check_ocr_legibility(frame) {
                let key = f.layer_id.clone().unwrap_or_default();
                if f.rule == "perception_ocr_clipped" {
                    if reported_clipped_text.insert(key) {
                        findings.push(f);
                    }
                } else if reported_missing_text.insert(key) {
                    findings.push(f);
                }
            }
            for f in check_focal_occlusion(frame) {
                let key = f.layer_id.clone().unwrap_or_default();
                if reported_occlusion.insert(key) {
                    findings.push(f);
                }
            }
        }
    }

    findings
}

fn check_blank_or_corrupt(frame: &FramePerception) -> Option<Finding> {
    if frame.corrupt {
        let mut f = Finding::new(
            "perception_blank_frame",
            Severity::Error,
            format!(
                "Rendered frame at {:.2}s looks corrupt or unreadable.",
                frame.time
            ),
        );
        f.at = Some(frame.time);
        f.measured = Some("corrupt".to_string());
        f.final_gate = true;
        return Some(f);
    }
    if frame.blank_or_flat && frame.expected_content {
        let mut f = Finding::new(
            "perception_blank_frame",
            Severity::Error,
            format!(
                "Rendered frame at {:.2}s is blank or flat (luma {:.2}, spread {:.3}) even though layers should be visible.",
                frame.time, frame.luma_mean, frame.luma_spread
            ),
        );
        f.at = Some(frame.time);
        f.measured = Some(format!(
            "luma {:.2}, spread {:.3}",
            frame.luma_mean, frame.luma_spread
        ));
        f.required = Some("visible non-flat pixels".to_string());
        f.final_gate = true;
        return Some(f);
    }
    None
}

fn normalize_alnum(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn token_overlap(expected: &str, observed: &str) -> f64 {
    let exp_norm = normalize_alnum(expected);
    let obs_norm = normalize_alnum(observed);
    if exp_norm.is_empty() || obs_norm.is_empty() {
        return 0.0;
    }
    if obs_norm.contains(&exp_norm) || exp_norm.contains(&obs_norm) {
        let shorter = exp_norm.len().min(obs_norm.len()) as f64;
        let longer = exp_norm.len().max(obs_norm.len()) as f64;
        return shorter / longer.max(1.0);
    }
    let exp_words: Vec<String> = expected
        .split_whitespace()
        .map(normalize_alnum)
        .filter(|w| !w.is_empty())
        .collect();
    if exp_words.is_empty() {
        return 0.0;
    }
    let hits = exp_words
        .iter()
        .filter(|w| w.len() >= 2 && obs_norm.contains(w.as_str()))
        .count();
    hits as f64 / exp_words.len() as f64
}

fn is_box_clipped(bx: [f64; 4]) -> bool {
    let [x, y, w, h] = bx;
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0
    {
        return false;
    }
    x < OCR_CLIP_MARGIN
        || y < OCR_CLIP_MARGIN
        || x + w > 1.0 - OCR_CLIP_MARGIN
        || y + h > 1.0 - OCR_CLIP_MARGIN
}

fn check_ocr_legibility(frame: &FramePerception) -> Vec<Finding> {
    let mut out = Vec::new();
    for expected in &frame.expected_text {
        let exp_norm = normalize_alnum(&expected.text);
        if exp_norm.len() < 3 {
            continue;
        }
        let mut best: Option<(&OcrBox, f64)> = None;
        for ocr in &frame.ocr_boxes {
            let score = token_overlap(&expected.text, &ocr.text);
            if best.is_none_or(|(_, prev)| score > prev) {
                best = Some((ocr, score));
            }
        }
        let label = expected
            .name
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or(&expected.layer_id);

        match best {
            Some((ocr, score))
                if {
                    let obs_norm = normalize_alnum(&ocr.text);
                    score >= OCR_MATCH_MIN
                        || (exp_norm.len() >= OCR_TRUNCATE_MIN_LEN
                            && obs_norm.len() >= 4
                            && (exp_norm.contains(&obs_norm) || score >= 0.30))
                } =>
            {
                let obs_norm = normalize_alnum(&ocr.text);
                let truncated = exp_norm.len() >= OCR_TRUNCATE_MIN_LEN
                    && (obs_norm.len() as f64) < (exp_norm.len() as f64 * OCR_TRUNCATE_RATIO);
                if is_box_clipped(ocr.bx) || truncated {
                    let reason = if is_box_clipped(ocr.bx) {
                        "clipped near frame edge"
                    } else {
                        "partially truncated in rendered pixels"
                    };
                    let mut f = Finding::new(
                        "perception_ocr_clipped",
                        Severity::Warn,
                        format!(
                            "Text \"{}\" ({label}) at {:.2}s appears {reason} (OCR saw \"{}\").",
                            quote_text(&expected.text),
                            frame.time,
                            quote_text(&ocr.text),
                        ),
                    );
                    f.layer_id = Some(expected.layer_id.clone());
                    f.item_id = Some(expected.layer_id.clone());
                    f.at = Some(frame.time);
                    f.measured = Some(quote_text(&ocr.text));
                    f.required = Some(quote_text(&expected.text));
                    out.push(f);
                }
            }
            _ => {
                // Also check whether combined OCR text across adjacent boxes covers expected text
                let joined = frame
                    .ocr_boxes
                    .iter()
                    .map(|b| b.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                let combined_score = token_overlap(&expected.text, &joined);
                if combined_score >= OCR_MATCH_MIN {
                    continue;
                }
                let mut f = Finding::new(
                    "perception_ocr_missing",
                    Severity::Warn,
                    format!(
                        "Text \"{}\" ({label}) at {:.2}s was not legible in rendered pixels (OCR did not match it).",
                        quote_text(&expected.text),
                        frame.time,
                    ),
                );
                f.layer_id = Some(expected.layer_id.clone());
                f.item_id = Some(expected.layer_id.clone());
                f.at = Some(frame.time);
                f.required = Some(quote_text(&expected.text));
                out.push(f);
            }
        }
    }
    out
}

fn box_area(bx: [f64; 4]) -> f64 {
    if bx.iter().any(|v| !v.is_finite()) || bx[2] <= 0.0 || bx[3] <= 0.0 {
        return 0.0;
    }
    bx[2] * bx[3]
}

fn intersection_over_target(overlay: [f64; 4], target: [f64; 4]) -> f64 {
    let target_area = box_area(target);
    if target_area <= 0.0 || overlay.iter().any(|v| !v.is_finite()) {
        return 0.0;
    }
    let ix0 = overlay[0].max(target[0]);
    let iy0 = overlay[1].max(target[1]);
    let ix1 = (overlay[0] + overlay[2]).min(target[0] + target[2]);
    let iy1 = (overlay[1] + overlay[3]).min(target[1] + target[3]);
    let iw = (ix1 - ix0).max(0.0);
    let ih = (iy1 - iy0).max(0.0);
    (iw * ih) / target_area
}

fn check_focal_occlusion(frame: &FramePerception) -> Vec<Finding> {
    let mut out = Vec::new();
    let focal_faces: Vec<(&str, [f64; 4], f64)> = frame
        .face_boxes
        .iter()
        .copied()
        .filter(|bx| box_area(*bx) >= 0.005)
        .map(|bx| ("face", bx, FACE_OCCLUSION_SHARE))
        .collect();
    let focal_salient: Vec<(&str, [f64; 4], f64)> = frame
        .saliency_boxes
        .iter()
        .copied()
        .filter(|bx| {
            let area = box_area(*bx);
            (SALIENCY_MIN_AREA..=SALIENCY_MAX_AREA).contains(&area)
        })
        .map(|bx| ("focal subject", bx, SALIENCY_OCCLUSION_SHARE))
        .collect();

    for overlay in &frame.expected_overlays {
        let ov_area = box_area(overlay.bx);
        // Full-frame washes/scrims are not discrete occluding overlays.
        if ov_area <= 0.0 || ov_area >= 0.72 {
            continue;
        }
        let label = overlay
            .name
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or(&overlay.layer_id);

        let hit =
            focal_faces
                .iter()
                .chain(focal_salient.iter())
                .find_map(|(kind, target, threshold)| {
                    let share = intersection_over_target(overlay.bx, *target);
                    (share >= *threshold).then_some((*kind, share))
                });

        if let Some((kind, share)) = hit {
            let mut f = Finding::new(
                "perception_focal_occlusion",
                Severity::Warn,
                format!(
                    "Overlay \"{label}\" at {:.2}s covers {:.0}% of the detected {kind}.",
                    frame.time,
                    share * 100.0
                ),
            );
            f.layer_id = Some(overlay.layer_id.clone());
            f.item_id = Some(overlay.layer_id.clone());
            f.at = Some(frame.time);
            f.measured = Some(format!("{:.0}% covered", share * 100.0));
            out.push(f);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ExpectedOverlayLayer, ExpectedTextLayer};

    fn clean_frame() -> FramePerception {
        FramePerception {
            time: 1.5,
            width: 1280,
            height: 720,
            luma_mean: 0.45,
            luma_spread: 0.22,
            blank_or_flat: false,
            corrupt: false,
            expected_content: true,
            ocr_boxes: vec![OcrBox {
                text: "Launch Faster".to_string(),
                bx: [0.10, 0.72, 0.35, 0.08],
                confidence: 0.96,
            }],
            saliency_boxes: vec![[0.35, 0.15, 0.28, 0.42]],
            face_boxes: vec![[0.42, 0.18, 0.12, 0.16]],
            expected_text: vec![ExpectedTextLayer {
                layer_id: "L1".to_string(),
                name: Some("Headline".to_string()),
                text: "Launch Faster".to_string(),
                bx: [0.10, 0.72, 0.35, 0.08],
            }],
            expected_overlays: vec![ExpectedOverlayLayer {
                layer_id: "L1".to_string(),
                name: Some("Headline".to_string()),
                bx: [0.10, 0.72, 0.35, 0.08],
            }],
            siglip_embedding_ok: true,
        }
    }

    #[test]
    fn clean_frame_passes_all_perception_checks() {
        let facts = PerceptionFacts {
            frames: vec![clean_frame()],
            vision_ran: true,
            siglip_ran: true,
            mean_vector_present: true,
        };
        assert!(check_perception(&facts).is_empty());
    }

    #[test]
    fn detects_blank_flat_and_corrupt_frames() {
        let mut flat = clean_frame();
        flat.blank_or_flat = true;
        flat.luma_mean = 0.01;
        flat.luma_spread = 0.002;
        let findings = check_perception(&PerceptionFacts {
            frames: vec![flat],
            vision_ran: false,
            siglip_ran: false,
            mean_vector_present: false,
        });
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].rule, "perception_blank_frame");
        assert_eq!(findings[0].severity, Severity::Error);
        assert!(findings[0].final_gate);

        let mut corrupt = clean_frame();
        corrupt.corrupt = true;
        let findings = check_perception(&PerceptionFacts {
            frames: vec![corrupt],
            vision_ran: false,
            siglip_ran: false,
            mean_vector_present: false,
        });
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].rule, "perception_blank_frame");
    }

    #[test]
    fn detects_missing_and_clipped_ocr_text() {
        let mut missing = clean_frame();
        missing.ocr_boxes.clear();
        let findings = check_perception(&PerceptionFacts {
            frames: vec![missing],
            vision_ran: true,
            siglip_ran: false,
            mean_vector_present: false,
        });
        assert!(findings.iter().any(|f| f.rule == "perception_ocr_missing"));

        let mut clipped = clean_frame();
        clipped.ocr_boxes = vec![OcrBox {
            text: "Launch Faster".to_string(),
            bx: [0.72, 0.72, 0.278, 0.08],
            confidence: 0.9,
        }];
        let findings = check_perception(&PerceptionFacts {
            frames: vec![clipped],
            vision_ran: true,
            siglip_ran: false,
            mean_vector_present: false,
        });
        assert!(findings.iter().any(|f| f.rule == "perception_ocr_clipped"));

        let mut truncated = clean_frame();
        truncated.expected_text[0].text = "Build Something Extraordinary".to_string();
        truncated.ocr_boxes = vec![OcrBox {
            text: "Build Some".to_string(),
            bx: [0.10, 0.72, 0.20, 0.08],
            confidence: 0.9,
        }];
        let findings = check_perception(&PerceptionFacts {
            frames: vec![truncated],
            vision_ran: true,
            siglip_ran: false,
            mean_vector_present: false,
        });
        assert!(findings.iter().any(|f| f.rule == "perception_ocr_clipped"));
    }

    #[test]
    fn detects_focal_subject_occlusion_on_face_and_saliency() {
        let mut on_face = clean_frame();
        on_face.expected_overlays = vec![ExpectedOverlayLayer {
            layer_id: "L2".to_string(),
            name: Some("Banner".to_string()),
            bx: [0.38, 0.16, 0.20, 0.18],
        }];
        let findings = check_perception(&PerceptionFacts {
            frames: vec![on_face],
            vision_ran: true,
            siglip_ran: false,
            mean_vector_present: false,
        });
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].rule, "perception_focal_occlusion");
        assert!(findings[0].message.contains("face"));

        let mut on_salient = clean_frame();
        on_salient.face_boxes.clear();
        on_salient.expected_overlays = vec![ExpectedOverlayLayer {
            layer_id: "L3".to_string(),
            name: Some("Badge".to_string()),
            bx: [0.35, 0.15, 0.20, 0.35],
        }];
        let findings = check_perception(&PerceptionFacts {
            frames: vec![on_salient],
            vision_ran: true,
            siglip_ran: false,
            mean_vector_present: false,
        });
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].rule, "perception_focal_occlusion");
        assert!(findings[0].message.contains("focal subject"));
    }

    #[test]
    fn check_scene_runs_perception_rules_when_context_provides_facts() {
        let mut doc = kino_schema::create_document();
        let mut scene = kino_schema::create_scene_with_id("s1");
        scene.width = 1280.0;
        scene.height = 720.0;
        scene.duration = 3.0;
        doc.scenes = vec![scene.clone()];
        let mut flat = clean_frame();
        flat.blank_or_flat = true;
        flat.luma_spread = 0.001;
        let mut ctx = crate::types::CheckContext::new();
        ctx.perception = Some(PerceptionFacts {
            frames: vec![flat],
            vision_ran: false,
            siglip_ran: false,
            mean_vector_present: false,
        });
        let report = crate::catalog::check_scene(
            &doc,
            &scene,
            &crate::types::CheckOptions::data_only(),
            &ctx,
        )
        .expect("check_scene");
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.rule == "perception_blank_frame"),
            "expected perception_blank_frame via check_scene wiring"
        );
        assert!(report.final_render_blocked);
    }
}
