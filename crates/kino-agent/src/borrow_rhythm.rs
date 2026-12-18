//! edit {ops:[{op:"borrow_rhythm", ref, fit?, at?, scene?, seed?, order?}]}
//! (`service-soundtrack.mjs withBorrowedRhythm`): a saved reference's skeleton (`crate::skeleton`)
//! lent onto a scene as set_cues marks rhythm-1, rhythm-2, ... Only times come in: the footage
//! never enters the project. `edit` saves the reference in the project with the same agent-state
//! write that saves the edit (none on a dry run).

use kino_ops::{OperationContext, apply_operations};
use kino_schema::{CueKind, Document};
use kino_store::AgentState;
use serde_json::{Value, json};

use crate::AgentService;
use crate::references::{numbers_line, read_record, resolve_saved_id, saved_refs};
use crate::skeleton::{LendOptions, lend_note, lend_skeleton, reference_skeleton, seed_of};

/// `library {topic:"op", name:"borrow_rhythm"}` (`service-help.mjs BORROW_HELP`).
pub(crate) const HELP: &str = "borrow_rhythm {ref, fit?, at?, scene?, seed?, order?}: a reference's skeleton (library {topic:\"inspire\"}, its skeleton: line): its sections (holds, fast runs, steady stretches) scaled to the scene and each section's shot lengths in a new order seeded by the project id (seed:<n> overrides; the receipt prints it), never its cut times, become cue marks rhythm-1, rhythm-2, ... (kind marker) that at:\"cue:rhythm-3\" points at and board {snap:\"rhythm\"} moves the board's cuts onto; cuts move to the project's beat cues (else its rhythm) and the song's song- seams when fit_music marked them. order:\"exact\" keeps the reference's own order (reference_closeness may warn). fit (default true) scales the measured stretch to the scene (from at); fit:<seconds> to that length; fit:false keeps its seconds; marks past the scene are left out. at: seconds into the scene (default 0). scene: id or name (default the first). Borrowing again replaces the rhythm-* marks. Only times come in: the footage never enters the project. The reference is saved in the project.";

/// The lent marks: the next document, the receipt's line, the reference saved, the engine op.
pub(crate) struct Borrowed {
    pub document: Document,
    pub note: String,
    pub ref_id: String,
    pub op: Value,
}

fn number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|n: &f64| n.is_finite())
}

fn is_rhythm_mark(name: &str) -> bool {
    name.strip_prefix("rhythm-")
        .is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))
}

/// Lends the reference `op.ref` onto `op.sceneId` of `doc`. `state` is the project's agent state
/// the edit already read (its saved references and their keys).
pub(crate) fn apply(
    svc: &AgentService,
    doc: &Document,
    op: &Value,
    state: &AgentState,
) -> Result<Borrowed, String> {
    let raw = op
        .get("ref")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .ok_or_else(|| {
            format!(
                "borrow_rhythm needs ref: a reference from library {{topic:\"inspire\"}}, such as yt:dQw4w9WgXcQ. {HELP}"
            )
        })?;
    let id = resolve_saved_id(&saved_refs(state), raw);
    let Some(record) = read_record(&svc.config().data_dir, &id) else {
        return Err(format!(
            "{id} is not in kino's references: search for it first (library {{topic:\"inspire\", search}})."
        ));
    };
    // A YouTube reference is downloaded and measured by the measure verb (crate::ref_fetch).
    let save_copy = if id.starts_with("yt:") {
        format!("library {{topic:\"inspire\", name:\"measure {id}\"}} downloads and measures it")
    } else {
        "library {topic:\"inspire\", name:\"save <full path to a copy on this Mac>\", take:\"<what this edit takes>\"} measures a local copy".to_string()
    };
    if record.duration <= 0.0 {
        let why = record
            .no_strips
            .as_deref()
            .map(|why| format!(": {why}"))
            .unwrap_or_default();
        return Err(format!(
            "{id} is not measured yet ({}{why}). {save_copy}.",
            numbers_line(Some(&record))
        ));
    }
    let Some(cuts) = record.cuts.as_deref() else {
        let again = match &record.file {
            Some(file) => format!(
                "library {{topic:\"inspire\", name:\"save {file}\", take:\"<what this edit takes>\"}} measures it again"
            ),
            None => save_copy,
        };
        return Err(format!(
            "{id} was saved before kino kept its cut times ({}): {again}.",
            numbers_line(Some(&record))
        ));
    };
    let wanted = op.get("sceneId").and_then(Value::as_str);
    let scene = match wanted {
        Some(wanted) => doc
            .scenes
            .iter()
            .find(|s| s.id == wanted || s.name == wanted),
        None => doc.scenes.first(),
    }
    .ok_or_else(|| format!("No scene \"{}\".", wanted.unwrap_or("")))?;
    let length = if scene.duration.is_finite() {
        scene.duration
    } else {
        0.0
    };
    let at = number(op.get("at")).unwrap_or(0.0).max(0.0);
    // The skeleton scales to the scene by default; fit:false keeps the measured seconds.
    let fit = match op.get("fit") {
        Some(Value::Bool(false)) => None,
        None | Some(Value::Null) | Some(Value::Bool(true)) => Some((length - at).max(0.0)),
        other => number(other).filter(|f| *f > 0.0),
    };
    let cues = doc.cues.as_deref().unwrap_or(&[]);
    // The song's seams (fit_music marks them song-...) are the sections the pace maps onto.
    let seams: Vec<f64> = cues
        .iter()
        .filter(|c| c.kind == CueKind::Marker && c.name.starts_with("song-") && c.time.is_finite())
        .map(|c| c.time)
        .collect();
    let beat_cues: Vec<f64> = cues
        .iter()
        .filter(|c| c.kind == CueKind::Beat && c.time.is_finite())
        .map(|c| c.time)
        .collect();
    let bpm = doc
        .rhythm
        .as_ref()
        .map(|r| r.bpm)
        .filter(|b| *b > 0.0 && b.is_finite());
    let (beats, beats_from) = match bpm {
        _ if !beat_cues.is_empty() => {
            let from = format!("{} beat cues", beat_cues.len());
            (beat_cues, Some(from))
        }
        Some(bpm) => {
            let offset = doc.rhythm.as_ref().map_or(0.0, |r| r.offset);
            let count = (length * bpm / 60.0).ceil() as usize + 1;
            let grid = (0..count)
                .map(|index| offset + index as f64 * 60.0 / bpm)
                .collect();
            (
                grid,
                Some(format!("the project rhythm ({} bpm)", bpm.round())),
            )
        }
        None => (Vec::new(), None),
    };
    let skeleton = reference_skeleton(Some(&record.title), record.duration, cuts, record.fps)
        .ok_or_else(|| format!("{id} has no measured length."))?;
    let given = number(op.get("seed"));
    let lent = lend_skeleton(
        &skeleton,
        &LendOptions {
            length,
            at,
            fit,
            seed: given.map_or_else(|| seed_of(&doc.id), |seed| seed.round().abs() as u64),
            exact: op.get("order").and_then(Value::as_str) == Some("exact"),
            beats: &beats,
            seams: &seams,
            // The shortest lent shot is 6 frames of this project.
            fps: doc.fps.unwrap_or_default().as_f64(),
        },
    );
    let seed_from = if given.is_some() {
        "given"
    } else {
        "from the project id; seed:<n> overrides"
    };
    let note = lend_note(
        &skeleton,
        &lent,
        &id,
        beats_from.as_deref(),
        Some(seed_from),
    );
    let marks: Vec<Value> = lent
        .cues
        .iter()
        .enumerate()
        .map(|(index, time)| json!({ "name": format!("rhythm-{}", index + 1), "time": time, "kind": "marker" }))
        .collect();
    // Borrowing again replaces the rhythm-* marks: the ones this lend does not set go.
    let remove: Vec<&str> = cues
        .iter()
        .filter(|c| c.kind == CueKind::Marker && is_rhythm_mark(&c.name))
        .map(|c| c.name.as_str())
        .filter(|name| !marks.iter().any(|mark| mark["name"] == *name))
        .collect();
    let mut set_cues = json!({ "type": "set_cues", "cues": marks });
    if !remove.is_empty() {
        set_cues["remove"] = json!(remove);
    }
    let applied = apply_operations(
        doc,
        std::slice::from_ref(&set_cues),
        &OperationContext::default(),
    )
    .map_err(|e| e.to_string())?;
    Ok(Borrowed {
        document: applied.document,
        note,
        ref_id: id,
        op: set_cues,
    })
}
