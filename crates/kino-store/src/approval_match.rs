//! When two calls ask the person the same question.

use crate::dashboard_state::{ApprovalRequest, FILM_APP};

/// What a start films, when the question is about that.
pub(crate) fn filmed_by(req: &ApprovalRequest) -> Option<&Vec<String>> {
    (req.kinds.iter())
        .find(|k| k.kind == FILM_APP)
        .and_then(|k| k.targets.as_ref())
}

/// What makes two calls the same question. Two starts that film the same thing are one, whatever
/// their length or name.
pub(crate) fn question_key(req: &ApprovalRequest) -> String {
    match filmed_by(req) {
        Some(targets) => serde_json::json!([req.verb, targets.first()]),
        None => serde_json::json!([req.verb, req.input]),
    }
    .to_string()
}
