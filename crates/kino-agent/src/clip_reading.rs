//! Reading clips for where they flash by themselves. The import does it for each new clip. A clip
//! an older kino imported is read once, when a check that draws or a final render meets it.

use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

use kino_quality::{ClipFlicker, Severity};
use kino_schema::{Document, LayerType, Scene};
use kino_store::MediaRecord;
use serde_json::Value;

use crate::AgentService;
use crate::check_facts::CheckFacts;
use crate::library_media::{SHOT_JOB, fails_again, scan};
use crate::review::exceeds_shot_decode_limit;

/// A check starts no other clip after this long: the next one goes on.
pub(crate) const CHECK_READS: Duration = Duration::from_secs(40);

/// What is known of where a clip flashes by itself.
enum Flicker {
    Known(ClipFlicker),
    /// It can be read now.
    NotYet,
    /// It cannot be read, and why.
    Never(String),
}

fn flicker_of(record: &MediaRecord) -> Flicker {
    let kept = (record.extra.get("flicker"))
        .and_then(|kept| serde_json::from_value::<ClipFlicker>(kept.clone()).ok());
    if let Some(kept) = kept.filter(|kept| kept.version >= ClipFlicker::VERSION) {
        return Flicker::Known(kept);
    }
    let failed = record.extra.get("shotsError").and_then(Value::as_str);
    if let Some(why) = failed.filter(|why| !why.is_empty() && fails_again(why)) {
        return Flicker::Never(why.to_string());
    }
    let side = |name: &str| record.extra.get(name).and_then(Value::as_f64);
    match (side("width"), side("height")) {
        (Some(width), Some(height)) if exceeds_shot_decode_limit(width, height) => {
            Flicker::Never("larger than 1080p".to_string())
        }
        _ => Flicker::NotYet,
    }
}

/// Adds what is known of the video `src` to the facts of a check.
pub(crate) fn add_flicker(src: &str, record: &MediaRecord, facts: &mut CheckFacts) {
    let why = match flicker_of(record) {
        Flicker::Known(flicker) => {
            facts.clip_flicker.insert(src.to_string(), flicker);
            return;
        }
        Flicker::NotYet => {
            facts.old_clips.insert(src.to_string(), record.clone());
            "an older kino imported it, the next check reads it".to_string()
        }
        Flicker::Never(why) => why,
    };
    facts.unread_clips.insert(src.to_string(), why);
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
        if last.is_some_and(|last| matches!(flicker_of(&last), Flicker::NotYet)) {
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
    (report.iter().flat_map(|report| &report.findings))
        .find(|finding| finding.rule == "flashing" && finding.severity == Severity::Info)
        .map_or_else(String::new, |finding| format!("\n{}", finding.message))
}
