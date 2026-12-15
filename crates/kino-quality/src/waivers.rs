//! Waiver matching and stale-waiver detection (`backend/agent/quality.mjs`).

use std::collections::HashSet;

use kino_anim::BACKGROUND_OWNER_ID;
use kino_schema::CheckWaiver;

use crate::catalog::{RuleSpec, rule_of};
use crate::check_view::CheckView;
use crate::types::Finding;

/// Maximum hold length (seconds) waived by a drawn-hold waiver (`footageTiming.js`).
pub const DRAWN_HOLD_SECONDS: f64 = 1.5;

/// Rules where a waiver on either layer in a pair waives the finding.
pub const EITHER_LAYER_WAIVERS: &[&str] = &["jump_cut"];

/// Result of matching waivers against one finding.
#[derive(Debug, Clone)]
pub struct WaiverMatch<'a> {
    pub waiver: Option<&'a CheckWaiver>,
    pub used: Vec<&'a CheckWaiver>,
}

/// Extracts the target IDs a finding can be waived by.
pub fn waiver_targets(finding: &Finding, view: &CheckView) -> HashSet<String> {
    let mut targets = HashSet::new();
    targets.insert(view.scene_id.clone());
    if let Some(layer_id) = &finding.layer_id {
        targets.insert(layer_id.clone());
    }
    if let Some(item_id) = &finding.item_id {
        targets.insert(item_id.clone());
        if let Some(item) = view.item_by_id(item_id) {
            if !item.source.layer_id.is_empty() && item.source.layer_id != BACKGROUND_OWNER_ID {
                targets.insert(item.source.layer_id.clone());
            }
            if let Some(inst) = &item.source.instance_id {
                targets.insert(inst.clone());
            }
            targets.insert(item.id.clone());
        }
    }
    targets
}

/// Identifies which row of `reference_range` a finding corresponds to (`brightness`, `contrast`, `text`, `voice`).
pub fn range_row_of(finding: &Finding) -> Option<&'static str> {
    let text = format!(
        "{} {}",
        finding.measured.as_deref().unwrap_or(""),
        finding.message
    )
    .to_ascii_lowercase();
    if text.contains("brightness") || text.contains("darker than") || text.contains("brighter than")
    {
        Some("brightness")
    } else if text.contains("contrast") {
        Some("contrast")
    } else if text.contains("text entrance") {
        Some("text")
    } else if text.contains("voice") || text.contains("speech") {
        Some("voice")
    } else {
        None
    }
}

/// Parses which `reference_range` rows a waiver reason names.
pub fn range_rows_of(reason: &str) -> Vec<&'static str> {
    let lower = reason.to_ascii_lowercase();
    let mut rows = Vec::new();
    if lower.contains("bright")
        || lower.contains("dark")
        || lower.contains("luma")
        || lower.contains("exposure")
    {
        rows.push("brightness");
    }
    if lower.contains("contrast") {
        rows.push("contrast");
    }
    if lower.contains("text") || lower.contains("title") || lower.contains("caption") {
        rows.push("text");
    }
    if lower.contains("voice")
        || lower.contains("speech")
        || lower.contains("music")
        || lower.contains("silent")
    {
        rows.push("voice");
    }
    if rows.is_empty() {
        // General waiver reason with no specific row keyword applies to all rows.
        rows.extend(["brightness", "contrast", "text", "voice"]);
    }
    rows
}

/// True when a waiver is specifically a drawn-hold (cel animation hold) waiver.
pub fn is_drawn_hold_waiver(waiver: &CheckWaiver) -> bool {
    let lower = waiver.reason.to_ascii_lowercase();
    lower.contains("drawn hold") || lower.contains("cel hold") || lower.contains("drawn on")
}

/// Matches a single waiver for `finding`.
pub fn waiver_for<'a>(
    finding: &Finding,
    view: &CheckView,
    waivers: &'a [CheckWaiver],
) -> Option<&'a CheckWaiver> {
    let targets = waiver_targets(finding, view);
    let row = if finding.rule == "reference_range" {
        range_row_of(finding)
    } else {
        None
    };
    let held = match (finding.at, finding.until) {
        (Some(at), Some(until)) => (until - at).max(0.0),
        _ => f64::INFINITY,
    };
    let drawn_kept = |waiver: &CheckWaiver| {
        held < DRAWN_HOLD_SECONDS && (waiver.code != "frozen_footage" || finding.native)
    };
    waivers.iter().find(|waiver| {
        waiver.code == finding.rule
            && (waiver.target == "*" || targets.contains(&waiver.target))
            && row.is_none_or(|r| range_rows_of(&waiver.reason).contains(&r))
            && (!is_drawn_hold_waiver(waiver) || drawn_kept(waiver))
    })
}

/// Matches waivers against a finding, handling multi-layer findings (`item_ids.len() > 1`)
/// and `EITHER_LAYER_WAIVERS` (`jump_cut`).
pub fn waivers_for<'a>(
    finding: &Finding,
    view: &CheckView,
    waivers: &'a [CheckWaiver],
) -> WaiverMatch<'a> {
    if finding.item_ids.len() <= 1 {
        let matched = waiver_for(finding, view, waivers);
        let used = matched.into_iter().collect();
        return WaiverMatch {
            waiver: matched,
            used,
        };
    }

    let mut each: Vec<Option<&'a CheckWaiver>> = Vec::with_capacity(finding.item_ids.len());
    for item_id in &finding.item_ids {
        let mut probe = finding.clone();
        probe.item_id = Some(item_id.clone());
        each.push(waiver_for(&probe, view, waivers));
    }

    let covered = if EITHER_LAYER_WAIVERS.contains(&finding.rule.as_str()) {
        each.iter().any(Option::is_some)
    } else {
        each.iter().all(Option::is_some)
    };

    let mut used = Vec::new();
    for w in each.iter().flatten() {
        if !used
            .iter()
            .any(|existing: &&CheckWaiver| std::ptr::eq(*existing, *w))
        {
            used.push(*w);
        }
    }

    WaiverMatch {
        waiver: if covered {
            each.into_iter().flatten().next()
        } else {
            None
        },
        used,
    }
}

/// Returns waivers belonging to rules that ran but silenced no finding.
pub fn stale_waivers(
    waivers: &[CheckWaiver],
    used_indices: &HashSet<usize>,
    pixels_ran: bool,
) -> Vec<CheckWaiver> {
    waivers
        .iter()
        .enumerate()
        .filter(|(idx, waiver)| {
            if used_indices.contains(idx) {
                return false;
            }
            let Some(rule): Option<&RuleSpec> = rule_of(&waiver.code) else {
                return false;
            };
            !rule.ask_only && (pixels_ran || !rule.needs_pixels)
        })
        .map(|(_, w)| w.clone())
        .collect()
}
