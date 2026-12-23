//! What stops a final render, said to the agent, and the question to the person when the agent's
//! tries are used up (`final_tries.rs` counts them).

use kino_quality::Finding;
use kino_schema::{Document, Scene};
use serde_json::Value;

use crate::AgentService;
use crate::final_tries::{Anyway, EXPORT_ANYWAY, judge, key_of, remember, tries};
use crate::refs::code_of;
use crate::types::{AgentError, CallerContext, ToolResponse};

/// Why a final render does not go out yet.
#[derive(Debug, PartialEq)]
pub(crate) enum Blocked {
    /// Nothing could be checked: the words of the refusal.
    Unchecked(String),
    /// The findings that block it, and whether this is a real edit.
    Found(Vec<Finding>, bool),
}

#[cfg(test)]
impl Blocked {
    /// Whether a rule or a refusal with `word` in it is what blocks it.
    pub(crate) fn names(&self, word: &str) -> bool {
        match self {
            Self::Unchecked(words) => words.contains(word),
            Self::Found(found, _) => found.iter().any(|f| f.rule.contains(word)),
        }
    }
}

/// The refusal's words: each finding with what this try can still change about it.
fn blocked_words(
    blocking: &[Finding],
    scene: &Scene,
    codes: &kino_store::AgentCodes,
    tried: impl Fn(&Finding) -> usize,
) -> String {
    let scene_name = code_of(&scene.id, codes).unwrap_or(&scene.id).to_string();
    let count = blocking.len();
    let mut lines = vec![format!(
        "{count} open finding{} in {scene_name} block a final render (fix each):",
        if count == 1 { "" } else { "s" }
    )];
    for f in blocking.iter().take(12) {
        let target = f
            .item_id
            .as_deref()
            .or(f.layer_id.as_deref())
            .map(|id| format!(" [{}]", code_of(id, codes).unwrap_or(id)))
            .unwrap_or_default();
        let level = kino_quality::level_of(f, true);
        let more = if tried(f) > 0 {
            format!(
                " (still there after a change: do not repeat it. {})",
                crate::plain_rules::plain(&f.rule).other
            )
        } else if level == kino_quality::Level::Look {
            " (one try, then it goes out)".to_string()
        } else {
            String::new()
        };
        lines.push(format!(
            "  {} {}{target}: {}{more}",
            f.severity.as_str(),
            f.rule,
            f.message
        ));
    }
    if count > 12 {
        lines.push(format!("  +{} more", count - 12));
    }
    lines.join("\n")
}

/// The refusal of a scene whose program could not be drawn to check it.
pub(crate) fn program_unchecked(
    scene: &Scene,
    codes: &kino_store::AgentCodes,
    why: &str,
) -> String {
    let name = code_of(&scene.id, codes).unwrap_or(&scene.id);
    format!(
        "{name} has a GPU program, and its pictures could not be checked ({why}). A final render needs that check: run it where kino has a graphics adapter, or remove the program."
    )
}

/// One final render being judged against its check.
pub(crate) struct Judging<'a> {
    pub svc: &'a AgentService,
    pub project_id: &'a str,
    pub rev: u64,
    pub doc: &'a Document,
    pub scene: &'a Scene,
    pub caller: &'a CallerContext,
    pub sent: &'a Value,
    pub gate_fps: Option<f64>,
}

/// Whether what the check found still stops this final (`final_tries.rs`): `Ok` holds the line
/// about what goes out with it, `Err` the refusal, or the question to the person when every
/// problem left was tried enough.
pub(crate) async fn judge_final(
    on: &Judging<'_>,
    blocked: Blocked,
) -> Result<Result<String, ToolResponse>, AgentError> {
    let Judging { svc, rev, .. } = *on;
    let (found, real) = match blocked {
        Blocked::Unchecked(words) => {
            return Ok(Err(check_failed(words, on.gate_fps)));
        }
        Blocked::Found(found, real) => (found, real),
    };
    let state = svc.agent_state().read(on.project_id).await?;
    let anyway = Anyway {
        approved: on.caller.approved.as_ref(),
        own: crate::notes::by_person(on.caller) && on.sent["anyway"] == true,
    };
    let mut judged = judge(&state, &anyway, (&on.scene.id, rev), found, real);
    let codes = crate::refs::assign_codes(&state.codes, on.doc, &Default::default());
    let named = |f: &Finding| {
        // The person reads this: the layer's own name, not its code.
        let id = f.item_id.as_deref().or(f.layer_id.as_deref());
        let layer = id.and_then(|id| on.scene.layers.iter().find(|l| l.id == id));
        let place = layer.map_or(on.scene.name.as_str(), |layer| layer.name.as_str());
        let at = f.at.map(|t| format!(" at {t:.1} s")).unwrap_or_default();
        format!("{} ({place}{at})", crate::plain_rules::plain(&f.rule).title)
    };
    if judged.stuck {
        let mut names: Vec<String> = judged.stops.iter().map(named).collect();
        names.dedup();
        let more = names.len().saturating_sub(4);
        names.truncate(4);
        let more = if more > 0 {
            format!("; {more} more")
        } else {
            String::new()
        };
        let mut keys: Vec<String> = (judged.stops.iter())
            .map(|f| key_of(f, &on.scene.id))
            .collect();
        keys.dedup();
        let summary = format!(
            "Export \"{}\" anyway? 2 tries did not fix: {}{more}",
            on.doc.name,
            names.join("; ")
        );
        let ask = crate::approvals::ask(EXPORT_ANYWAY, summary, Some(keys));
        let asked = crate::approvals::approval_for(
            svc,
            on.caller,
            vec![ask],
            Some(on.project_id),
            crate::types::ToolVerb::Render,
            on.sent,
            Some(rev),
        )
        .await?;
        if let Some(asked) = asked {
            return Ok(Err(asked.with_next("render {\"quality\":\"draft\"}")));
        }
        judged.left.append(&mut judged.stops);
    }
    if !judged.stops.is_empty() {
        let tried = |f: &Finding| tries(&state, &key_of(f, &on.scene.id), rev);
        let words = blocked_words(&judged.stops, on.scene, &codes, tried);
        // The person's own export is no try of the agent's.
        if !crate::notes::by_person(on.caller) {
            let keys: Vec<String> = (judged.stops.iter())
                .map(|f| key_of(f, &on.scene.id))
                .collect();
            svc.agent_state()
                .update(on.project_id, |state| {
                    remember(state, keys.iter().map(String::as_str), rev);
                })
                .await?;
        }
        return Ok(Err(check_failed(words, on.gate_fps)));
    }
    if judged.left.is_empty() {
        return Ok(Ok(String::new()));
    }
    let names: Vec<String> = judged.left.iter().map(named).collect();
    Ok(Ok(format!(
        "\ngoes out with {} thing(s) to look at: {}. Say so in your last message.",
        names.len(),
        names.join("; ")
    )))
}

/// `gate_fps`: the render's own rate when it is not the project's, which a check then has to name
/// to read the same frames.
fn check_failed(mut words: String, gate_fps: Option<f64>) -> ToolResponse {
    if let Some(fps) = gate_fps {
        words.push_str(&format!(
            "\nRead at this render's {fps} fps: check {{\"fps\":{fps}}} reads the same frames."
        ));
    }
    ToolResponse::error("check_failed", words).with_next(
        "check {fix:\"auto\"} applies the safe fixes; fix the rest with edit. A draft render is allowed now.",
    )
}

/// A step of the order of work that Auto mode let pass, for the final's receipt.
pub(crate) fn left_out(step: &ToolResponse) -> String {
    format!("\nleft out (auto mode): {}", step.text)
}
