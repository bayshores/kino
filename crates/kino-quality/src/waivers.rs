//! Waiver matching and stale-waiver detection.

use std::collections::HashSet;

use kino_anim::BACKGROUND_OWNER_ID;
use kino_schema::{CheckWaiver, Scene};

use crate::catalog::{RuleEvaluator, RuleSpec, blocks_final, rule_of};
use crate::check_view::CheckView;
use crate::seen::SEEN_RULES;
use crate::types::{CheckReport, Finding, Severity, SeverityCounts};

/// Maximum hold length (seconds) waived by a drawn-hold waiver.
pub const DRAWN_HOLD_SECONDS: f64 = 1.5;

/// Rules where a waiver on either layer in a pair waives the finding.
pub const EITHER_LAYER_WAIVERS: &[&str] = &["jump_cut"];

/// What a waiver may name besides a finding's own IDs: the scene, and what an item was made from.
pub trait WaiverScope {
    fn scene_id(&self) -> &str;
    /// The layer and component copy an item came from; none for findings that name layers.
    fn origins(&self, item_id: &str) -> Vec<String>;
}

impl WaiverScope for CheckView {
    fn scene_id(&self) -> &str {
        &self.scene_id
    }

    fn origins(&self, item_id: &str) -> Vec<String> {
        let Some(item) = self.item_by_id(item_id) else {
            return Vec::new();
        };
        let layer = Some(&item.source.layer_id)
            .filter(|id| !id.is_empty() && id.as_str() != BACKGROUND_OWNER_ID);
        layer
            .into_iter()
            .chain(&item.source.instance_id)
            .chain([&item.id])
            .cloned()
            .collect()
    }
}

/// A scene as written: the findings made from it name its layers.
impl WaiverScope for Scene {
    fn scene_id(&self) -> &str {
        &self.id
    }

    fn origins(&self, _item_id: &str) -> Vec<String> {
        Vec::new()
    }
}

/// Result of matching waivers against one finding.
#[derive(Debug, Clone)]
pub struct WaiverMatch<'a> {
    pub waiver: Option<&'a CheckWaiver>,
    pub used: Vec<&'a CheckWaiver>,
}

/// Extracts the target IDs a finding can be waived by.
pub fn waiver_targets(finding: &Finding, scope: &impl WaiverScope) -> HashSet<String> {
    let mut targets = HashSet::new();
    targets.insert(scope.scene_id().to_string());
    if let Some(layer_id) = &finding.layer_id {
        targets.insert(layer_id.clone());
    }
    if let Some(item_id) = &finding.item_id {
        targets.insert(item_id.clone());
        targets.extend(scope.origins(item_id));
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
    scope: &impl WaiverScope,
    waivers: &'a [CheckWaiver],
) -> Option<&'a CheckWaiver> {
    let targets = waiver_targets(finding, scope);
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
    scope: &impl WaiverScope,
    waivers: &'a [CheckWaiver],
) -> WaiverMatch<'a> {
    if finding.item_ids.len() <= 1 {
        let matched = waiver_for(finding, scope, waivers);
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
        each.push(waiver_for(&probe, scope, waivers));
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

/// Marks each finding a waiver covers as waived, with its reason. The answer is the index of every
/// waiver that matched something.
pub fn apply_waivers(
    findings: &mut [Finding],
    scope: &impl WaiverScope,
    waivers: &[CheckWaiver],
) -> HashSet<usize> {
    let mut used = HashSet::new();
    for finding in findings {
        let matched = waivers_for(finding, scope, waivers);
        if let Some(waiver) = matched.waiver {
            finding.waived = true;
            finding.waiver_reason = Some(waiver.reason.clone());
        }
        used.extend(
            (matched.used.iter())
                .filter_map(|one| waivers.iter().position(|cand| std::ptr::eq(cand, *one))),
        );
    }
    used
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
            let drawn = rule.needs_pixels || SEEN_RULES.contains(&rule.code);
            // The deep check adds its findings later, so nothing here says they are gone.
            let deep = matches!(rule.evaluator, RuleEvaluator::Deep);
            !rule.ask_only && !deep && (pixels_ran || !drawn)
        })
        .map(|(_, w)| w.clone())
        .collect()
}

impl CheckReport {
    /// Adds findings measured outside the rules, waived by the same waivers as the rules' own: the
    /// counts and the final-render gate follow, and a waiver used here is no longer stale.
    pub fn add_findings(
        &mut self,
        mut added: Vec<Finding>,
        scope: &impl WaiverScope,
        waivers: &[CheckWaiver],
        real: bool,
    ) {
        let used = apply_waivers(&mut added, scope, waivers);
        self.stale_waivers
            .retain(|stale| !used.iter().any(|&index| &waivers[index] == stale));
        let (waived, open): (Vec<_>, Vec<_>) = added.into_iter().partition(|f| f.waived);
        self.waived.extend(waived);
        self.findings.extend(open);
        let of = |severity| {
            (self.findings.iter())
                .filter(|f| f.severity == severity)
                .count()
        };
        self.counts = SeverityCounts {
            error: of(Severity::Error),
            warn: of(Severity::Warn),
            info: of(Severity::Info),
            waived: self.waived.len(),
        };
        self.final_render_blocked = self.findings.iter().any(|f| blocks_final(f, real));
    }
}
