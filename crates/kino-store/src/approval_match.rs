//! When two calls ask the person the same question, and when an earlier answer still counts.

use crate::dashboard_state::{ApprovalRecord, ApprovalRequest, FILM_APP, FILM_RISKY, FILM_SITE};

/// The filming kind a question is about, with what the yes would cover.
pub(crate) fn filmed_by(req: &ApprovalRequest) -> Option<(&str, &Vec<String>)> {
    (req.kinds.iter())
        .find(|k| [FILM_APP, FILM_SITE, FILM_RISKY].contains(&k.kind.as_str()))
        .and_then(|k| Some((k.kind.as_str(), k.targets.as_ref()?)))
}

/// What makes two calls the same question. Two calls that film the same thing or press the same
/// button are one, whatever else is in them, and so is one call sent again with another `why`.
pub(crate) fn question_key(req: &ApprovalRequest) -> String {
    match filmed_by(req) {
        Some((_, targets)) => serde_json::json!([req.verb, targets.first()]),
        None => {
            let mut same = req.input.clone();
            if let Some(fields) = same.as_object_mut() {
                fields.retain(|key, _| !matches!(key.as_str(), "why" | "next"));
            }
            serde_json::json!([req.verb, same])
        }
    }
    .to_string()
}

/// The person's yes to `kind` for everything in `targets` in this project, when that is their
/// latest answer about it and it is not used up.
pub(crate) fn standing_yes<'a>(
    approvals: &'a mut [ApprovalRecord],
    project_id: &str,
    kind: &str,
    targets: &[String],
) -> Option<&'a mut ApprovalRecord> {
    let about = |a: &ApprovalRecord| -> Option<(String, bool)> {
        let answered: &Vec<String> = a.targets.as_ref()?.get(kind)?;
        let by_person = matches!(a.via.as_deref(), Some("dashboard" | "chat"));
        let covers_all = targets.iter().all(|t| answered.contains(t));
        let says = match a.status.as_str() {
            "allowed" if by_person && a.used != Some(true) => covers_all.then_some(true),
            "denied" => {
                let part = answered.iter().all(|t| targets.contains(t));
                (covers_all || part).then_some(false)
            }
            _ => None,
        }?;
        Some((a.answered_at.clone()?, says))
    };
    (approvals.iter_mut())
        .filter(|a| a.project_id.as_deref() == Some(project_id))
        .filter_map(|a| about(a).map(|said| (said, a)))
        // The latest answer; a no wins a tie.
        .max_by_key(|((at, allowed), _)| (at.clone(), !allowed))
        .filter(|((_, allowed), _)| *allowed)
        .map(|(_, a)| a)
}
