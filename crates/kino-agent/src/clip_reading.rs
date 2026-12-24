//! Reading clips for where they flash by themselves. The import does it for each new clip. A clip
//! an older kino imported is read once, when a check that draws or a final render meets it.

use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

use kino_quality::{ClipFlicker, Finding, Severity, Unread};
use kino_schema::{Document, LayerType, Scene};
use kino_store::MediaRecord;
use serde_json::Value;

use crate::AgentService;
use crate::check_facts::CheckFacts;
use crate::library_media::{SHOT_JOB, TOO_LONG, fails_again, scan};
use crate::review::exceeds_shot_decode_limit;

/// A check starts no other clip after this long: the next one goes on.
pub(crate) const CHECK_READS: Duration = Duration::from_secs(40);

/// The receipt of a final render names this many places nobody looked at, and counts the rest.
const RECEIPT_NAMES: usize = 3;

/// Where a clip flashes by itself, or why nobody knows.
fn flicker_of(record: &MediaRecord) -> Result<ClipFlicker, Unread> {
    let kept = (record.extra.get("flicker"))
        .and_then(|kept| serde_json::from_value::<ClipFlicker>(kept.clone()).ok());
    if let Some(kept) = kept.filter(|kept| kept.version >= ClipFlicker::VERSION) {
        return Ok(kept);
    }
    let failed = record.extra.get("shotsError").and_then(Value::as_str);
    if let Some(why) = failed.filter(|why| !why.is_empty() && fails_again(why)) {
        return Err(if why.starts_with(TOO_LONG) {
            Unread::TooLong
        } else {
            Unread::Broken
        });
    }
    let side = |name: &str| record.extra.get(name).and_then(Value::as_f64);
    match (side("width"), side("height")) {
        (Some(width), Some(height)) if exceeds_shot_decode_limit(width, height) => {
            Err(Unread::TooLarge)
        }
        _ => Err(Unread::NotYet),
    }
}

/// Adds what is known of the video `src` to the facts of a check.
pub(crate) fn add_flicker(src: &str, record: &MediaRecord, facts: &mut CheckFacts) {
    match flicker_of(record) {
        Ok(flicker) => {
            facts.clip_flicker.insert(src.to_string(), flicker);
        }
        Err(why) => {
            facts.unread_clips.insert(src.to_string(), why);
            if why == Unread::NotYet {
                facts.old_clips.insert(src.to_string(), record.clone());
            }
        }
    }
}

/// Reads the `clips` that `scenes` show, one after another, and starts no other one after `most`.
/// True when something new is known.
pub(crate) async fn read_old_clips(
    svc: &AgentService,
    doc: &Document,
    scenes: &[&Scene],
    clips: &BTreeMap<String, MediaRecord>,
    most: Option<Duration>,
) -> bool {
    if clips.is_empty() {
        return false;
    }
    let shown = shown_clips(doc, scenes);
    let clips: Vec<&MediaRecord> = (clips.iter())
        .filter(|(src, _)| shown.contains(src.as_str()))
        .map(|(_, record)| record)
        .collect();
    let (began, mut news) = (Instant::now(), false);
    for (at, record) in clips.iter().enumerate() {
        if most.is_some_and(|most| began.elapsed() >= most) {
            break;
        }
        let name = record.name.as_deref().unwrap_or(&record.id);
        let (now, all) = (at + 1, clips.len());
        eprintln!("reading clip {now} of {all} for flashing, once a file: {name}");
        let _job = SHOT_JOB.lock().await;
        // Another call may have read it while this one waited.
        let last = svc.media().read_record(&record.id).ok().flatten();
        if last.is_some_and(|last| flicker_of(&last) == Err(Unread::NotYet)) {
            // Why it failed is kept with the clip, and the check says it.
            let _ = scan(svc, record).await;
        }
        news = true;
    }
    news
}

/// The files of the videos `scenes` show, with the scenes inside them.
fn shown_clips<'a>(doc: &'a Document, scenes: &[&'a Scene]) -> HashSet<&'a str> {
    let (mut scenes, mut at) = (scenes.to_vec(), 0);
    let mut found = HashSet::new();
    while let Some(scene) = scenes.get(at).copied() {
        at += 1;
        for layer in scene.layers.iter().filter(|layer| layer.visible) {
            if layer.layer_type == LayerType::Video {
                found.insert(layer.src.as_str());
            }
            let inside = (layer.component_scene_id.as_ref())
                .and_then(|id| doc.scenes.iter().find(|scene| scene.id == *id));
            if let Some(inside) = inside
                && !scenes.iter().any(|known| known.id == inside.id)
            {
                scenes.push(inside);
            }
        }
    }
    found
}

/// What nobody looked at for flashing, for the receipt of a final render.
pub(crate) fn unseen_note(svc: &AgentService, project_id: &str, scene_id: &str) -> String {
    let report = svc.last_full_check(project_id, scene_id);
    report.map_or_else(String::new, |report| unseen_lines(&report.findings))
}

fn unseen_lines(findings: &[Finding]) -> String {
    let unseen: Vec<&Finding> = (findings.iter())
        .filter(|finding| finding.rule == "flashing" && finding.severity == Severity::Info)
        .collect();
    let (named, more) = unseen.split_at(unseen.len().min(RECEIPT_NAMES));
    let mut lines: String = (named.iter())
        .map(|finding| format!("\n{}", finding.message))
        .collect();
    let clips = match more.len() {
        0 => return lines,
        1 => "is 1 more clip".to_string(),
        more => format!("are {more} more clips"),
    };
    lines.push_str(&format!(
        "\nAnd there {clips} I didn't check: check {{\"rules\":[\"flashing\"]}}."
    ));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_receipt_names_three_places_and_counts_the_rest() {
        let unseen = |many: usize| {
            let found = |at| Finding::new("flashing", Severity::Info, format!("Place {at}."));
            unseen_lines(&(1..=many).map(found).collect::<Vec<_>>())
        };
        assert_eq!(unseen(3), "\nPlace 1.\nPlace 2.\nPlace 3.");
        let four = unseen(4);
        assert!(
            four.starts_with(&unseen(3)) && !four.contains("Place 4"),
            "{four}"
        );
        assert!(four.contains("1 more"), "{four}");
    }
}
