//! What a person should know now about one video: what waits for them, why the agent stopped, and
//! every open warning in plain words with a picture of the spot. The app and the agent read the
//! same facts here; nothing is drawn until a picture is asked for.

use std::path::PathBuf;

use kino_quality::{ALWAYS_RULES, Finding, Severity, level_of};
use kino_render_gpu::ffmpeg_pipe::RgbaFrameBuffer;
use kino_schema::{Document, Scene};
use serde::Serialize;
use serde_json::{Value, json};

use crate::AgentService;
use crate::check::entries;
use crate::final_tries::{key_of, tries};
use crate::refs::assign_codes;
use crate::stage_media::StageMedia;
use crate::types::{AgentError, CallerContext, ToolResponse, ToolVerb};

/// The most warnings one answer lists; the worst come first.
const MOST: usize = 40;
const PICTURE_EDGE: u32 = 1280;
/// Where the last answer that stopped the agent is kept.
const LAST_STOP: &str = "lastStop";

/// What one answer does to the kept stop, which the app shows until a change is saved.
pub(crate) enum StopNote {
    Same,
    Stopped(Value),
    Gone,
}

impl StopNote {
    /// `changes`: the call is one that changes the project. The person's own call in the app says
    /// nothing about the agent.
    pub(crate) fn of(
        resp: &ToolResponse,
        verb: ToolVerb,
        caller: &CallerContext,
        changes: bool,
    ) -> Self {
        if caller.channel == "desktop" {
            return Self::Same;
        }
        let Some(signal) = resp.data.get("signal") else {
            return if resp.ok && changes {
                Self::Gone
            } else {
                Self::Same
            };
        };
        let words = resp.text.lines().next().unwrap_or_default();
        let words = crate::service::truncate_chars_utf8(words, 300);
        let at = chrono::Utc::now().to_rfc3339();
        Self::Stopped(json!({ "signal": signal, "verb": verb.as_str(), "words": words, "at": at }))
    }

    pub(crate) fn keep(&self, state: &mut kino_store::AgentState) {
        match self {
            Self::Same => {}
            Self::Stopped(stop) => {
                state.extra.insert(LAST_STOP.to_string(), stop.clone());
            }
            Self::Gone => {
                state.extra.remove(LAST_STOP);
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Warning {
    /// `rule@layer@seconds`: the same after an edit that leaves the problem where it is.
    pub id: String,
    pub rule: String,
    /// `broken`, `look` or `taste`.
    pub level: kino_quality::Level,
    /// No "export anyway" passes it.
    pub always: bool,
    pub title: String,
    pub why: String,
    /// What kino measured, in its own words.
    pub detail: String,
    pub scene: String,
    pub layer: Option<String>,
    pub layer_name: Option<String>,
    pub at: Option<f64>,
    pub until: Option<f64>,
    /// `[x, y, width, height]` in the scene's pixels.
    #[serde(rename = "box")]
    pub spot: Option<[i32; 4]>,
    pub measured: Option<String>,
    pub required: Option<String>,
    /// The agent's fix: ops as JSON, or words.
    pub fix: Option<String>,
    /// `check {fix:"auto"}` applies it.
    pub auto_fix: bool,
    /// Another way when that fix did not clear it.
    pub other_way: String,
    /// Changes that did not clear it, counted at the final render.
    pub tries: usize,
    /// `agent` (it is fixing it), `person` (asked to export anyway) or `nobody` (it goes out).
    pub waiting_for: &'static str,
    pub waived: Option<String>,
}

struct Seen {
    rev: u64,
    doc: std::sync::Arc<Document>,
    warnings: Vec<(Warning, Scene)>,
    /// False: only the document was read, so problems in the drawn picture are not known yet.
    pictures_checked: bool,
}

fn scenes_of<'a>(doc: &'a Document, asked: Option<&str>) -> Vec<&'a Scene> {
    match asked {
        Some(id) => doc.scenes.iter().filter(|s| s.id == id).collect(),
        None => doc.scenes.iter().filter(|s| !s.is_component).collect(),
    }
}

async fn see(
    svc: &AgentService,
    project_id: &str,
    scene: Option<&str>,
) -> Result<Seen, AgentError> {
    let entry = svc
        .store()
        .get_project_readonly(project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let (doc, rev) = (std::sync::Arc::clone(&entry.document), entry.revision);
    let state = svc.agent_state().read(project_id).await?;
    let codes = assign_codes(&state.codes, &doc, &Default::default());
    let real = crate::critique::real_edit(&state, &doc);
    let asked =
        (svc.dashboard_state()).pending_targets(project_id, crate::final_tries::EXPORT_ANYWAY);
    let mut warnings = Vec::new();
    let mut pictures_checked = true;
    let mut facts = None;
    for scene in scenes_of(&doc, scene) {
        let report = match svc.kept_full_check(project_id, rev, &scene.id) {
            Some(report) => report,
            None => {
                pictures_checked = false;
                let facts = facts.get_or_insert_with(|| {
                    crate::check_facts::gather_light(svc, project_id, &doc, &state, None)
                });
                svc.cached_data_check(project_id, rev, &doc, scene, None, facts)?
            }
        };
        let scene_code = crate::refs::ref_name(&scene.id, &codes);
        for entry in entries(&report, &codes) {
            let f: &Finding = entry.finding();
            if f.severity == Severity::Info || f.internal {
                continue;
            }
            let key = key_of(f, &scene.id);
            let level = level_of(f, real);
            let tried = tries(&state, &key, rev);
            let layer = f.item_id.as_deref().or(f.layer_id.as_deref());
            let layer = layer.and_then(|id| scene.layers.iter().find(|l| l.id == id));
            let place = layer.map_or_else(
                || scene_code.clone(),
                |layer| crate::refs::ref_name(&layer.id, &codes),
            );
            let words = crate::plain_rules::plain(&f.rule);
            let waiting_for = match level {
                _ if f.waived => "nobody",
                _ if asked.contains(&key) => "person",
                kino_quality::Level::Taste => "nobody",
                kino_quality::Level::Look if tried > 0 => "nobody",
                _ => "agent",
            };
            let at = f.at.map(|t| (t * 100.0).round() / 100.0);
            let warning = Warning {
                id: format!("{}@{place}@{}", f.rule, at.unwrap_or_default()),
                rule: f.rule.clone(),
                level,
                always: ALWAYS_RULES.contains(&f.rule.as_str()),
                title: words.title.to_string(),
                why: words.why.to_string(),
                detail: f.message.clone(),
                scene: scene_code.clone(),
                layer: layer.map(|_| place.clone()),
                layer_name: layer.map(|layer| layer.name.clone()),
                at,
                until: f.until,
                spot: f.bbox.or_else(|| {
                    let layer = layer?;
                    let b = kino_ops::layer_world_box(layer, &scene.layers, &doc.scenes, None);
                    let n = |v: f64| v.round() as i32;
                    Some([
                        n(b.left),
                        n(b.top),
                        n(b.right - b.left),
                        n(b.bottom - b.top),
                    ])
                }),
                measured: f.measured.clone(),
                required: f.required.clone(),
                fix: entry.fix_words().map(str::to_string),
                auto_fix: entry.is_auto(),
                other_way: words.other.to_string(),
                tries: tried,
                waiting_for,
                waived: f
                    .waived
                    .then(|| f.waiver_reason.clone().unwrap_or_default()),
            };
            warnings.push((warning, scene.clone()));
        }
    }
    // The worst first, then as they come in the video.
    warnings.sort_by(|(a, _), (b, _)| {
        let rank = |w: &Warning| (w.waived.is_some(), std::cmp::Reverse(w.level as u8));
        (rank(a).cmp(&rank(b))).then(a.at.unwrap_or(0.0).total_cmp(&b.at.unwrap_or(0.0)))
    });
    Ok(Seen {
        rev,
        doc,
        warnings,
        pictures_checked,
    })
}

fn pending(svc: &AgentService, project_id: &str) -> Vec<kino_store::ApprovalRecord> {
    let all = svc.dashboard_state().approvals(Some(project_id));
    all.into_iter().filter(|a| a.status == "pending").collect()
}

/// Everything the app shows about one video that is not going on by itself. `waiting` is what the
/// person can answer now, each with the calls that answer it; `lastStop` the last answer that
/// stopped the agent; `warnings` the open findings, worst first.
pub async fn read(
    svc: &AgentService,
    project_id: &str,
    scene: Option<&str>,
) -> Result<Value, AgentError> {
    let seen = see(svc, project_id, scene).await?;
    let state = svc.agent_state().read(project_id).await?;
    let mut waiting = Vec::new();
    let hold = svc.dashboard_state().hold();
    if hold.on {
        waiting.push(json!({
            "kind": "hold", "id": "hold", "stopsEverything": true, "since": hold.since,
            "question": "You paused the agent. Let it go on?", "note": hold.note,
            "allow": { "action": "unhold" },
        }));
    }
    for asked in pending(svc, project_id) {
        waiting.push(json!({
            "kind": "approval", "id": asked.id, "stopsEverything": false, "since": asked.created_at,
            "asks": asked.kinds, "question": asked.summary,
            "onlyYou": asked.kinds.iter().any(|kind| crate::approvals::only_person(kind)),
            "allow": { "action": "approve", "id": asked.id },
            "refuse": { "action": "reject", "id": asked.id },
        }));
    }
    if let Some(stop) = crate::stops::waiting_stop(&state) {
        waiting.push(json!({
            "kind": "stop", "id": stop.id, "stopsEverything": true,
            "asks": [stop.kind.as_str()], "question": stop.question,
        }));
    }
    let count = |level| {
        seen.warnings
            .iter()
            .filter(|(w, _)| w.level == level && w.waived.is_none())
            .count()
    };
    use kino_quality::Level;
    let counts = json!({
        "broken": count(Level::Broken), "look": count(Level::Look), "taste": count(Level::Taste),
    });
    // What the agent called fine with its reason: such a finding is no warning, so it shows here.
    let excused: Vec<Value> = (seen.doc.check_waivers.iter().flatten())
        .map(|waiver| {
            let all = seen.doc.scenes.iter().flat_map(|s| &s.layers);
            let layer = all.into_iter().find(|l| l.id == waiver.target);
            json!({
                "rule": waiver.code, "title": crate::plain_rules::plain(&waiver.code).title,
                "layerName": layer.map(|l| &l.name), "reason": waiver.reason,
            })
        })
        .collect();
    let more = seen.warnings.len().saturating_sub(MOST);
    let warnings: Vec<Warning> = seen.warnings.into_iter().map(|(w, _)| w).collect();
    Ok(json!({
        "project": project_id, "rev": seen.rev, "waiting": waiting,
        "lastStop": state.extra.get(LAST_STOP),
        "picturesChecked": seen.pictures_checked, "counts": counts, "excused": excused,
        "warnings": &warnings[..warnings.len().min(MOST)], "more": more,
    }))
}

/// A frame with the spot of one warning marked, kept with the other looks.
pub struct Picture {
    pub path: PathBuf,
    pub warning: Warning,
    /// False: the finding is about the whole picture, so no spot is marked.
    pub marked: bool,
}

pub async fn picture(
    svc: &AgentService,
    project_id: &str,
    id: &str,
) -> Result<Picture, AgentError> {
    let seen = see(svc, project_id, None).await?;
    let found = seen.warnings.into_iter().find(|(w, _)| w.id == id);
    let Some((warning, scene)) = found else {
        return Err(AgentError::NotFound(format!(
            "No open warning {id}: it is fixed, or its place or time changed. check {{}} lists them."
        )));
    };
    let media = StageMedia::new(svc.media());
    let (doc, rev, spot) = (seen.doc, seen.rev, warning.spot);
    // A finding with no time is about the whole scene: its middle shows it.
    let last = (scene.duration - 0.001).max(0.0);
    let at = warning.at.unwrap_or(scene.duration / 2.0).clamp(0.0, last);
    let (data_dir, project) = (svc.config().data_dir.clone(), project_id.to_string());
    let (path, marked) = tokio::task::spawn_blocking(move || {
        let (mut frames, ..) =
            crate::look::render_times(&media, &doc, &scene, &[at], PICTURE_EDGE, false)?;
        let mut frame = frames.remove(0);
        let marked = spot.is_some_and(|spot| mark(&mut frame, spot, scene.width));
        crate::look::cache_picture(&data_dir, &project, "warning", rev, &frame)
            .map(|path| (path, marked))
    })
    .await
    .map_err(|e| AgentError::Internal(format!("the picture could not be drawn: {e}")))??;
    Ok(Picture {
        path,
        warning,
        marked,
    })
}

/// Draws a red frame with a white edge around `spot` (scene pixels). False when the spot is not in
/// the picture.
fn mark(frame: &mut RgbaFrameBuffer, spot: [i32; 4], scene_width: f64) -> bool {
    let scale = f64::from(frame.width) / scene_width.max(1.0);
    let [x, y, w, h] = spot.map(|v| f64::from(v) * scale);
    let (width, height) = (f64::from(frame.width), f64::from(frame.height));
    if x >= width || y >= height || x + w <= 0.0 || y + h <= 0.0 {
        return false;
    }
    let line = (width / 260.0).max(3.0);
    let edge = (line / 2.0).max(1.0);
    // Kept inside the picture, so a spot at its edge still shows all four sides.
    let left = (x - 2.0 * line).max(0.0);
    let top = (y - 2.0 * line).max(0.0);
    let right = (x + w + 2.0 * line).min(width);
    let bottom = (y + h + 2.0 * line).min(height);
    for py in top as u32..bottom as u32 {
        for px in left as u32..right as u32 {
            let (fx, fy) = (f64::from(px), f64::from(py));
            let depth = (fx - left)
                .min(right - 1.0 - fx)
                .min(fy - top)
                .min(bottom - 1.0 - fy);
            let color = if depth < edge || (depth >= edge + line && depth < 2.0 * edge + line) {
                [255, 255, 255, 255]
            } else if depth < edge + line {
                [230, 30, 45, 255]
            } else {
                continue;
            };
            let at = (py as usize * frame.width as usize + px as usize) * 4;
            if let Some(pixel) = frame.data.get_mut(at..at + 4) {
                pixel.copy_from_slice(&color);
            }
        }
    }
    true
}

/// `look {mode:"frame", ref:"<warning id>"}`: the same picture and words for the agent.
pub(crate) async fn look(
    svc: &AgentService,
    project_id: &str,
    id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let Picture {
        path,
        warning: w,
        marked,
    } = picture(svc, project_id, id).await?;
    let mut text = format!("{}: {} {}", w.title, w.why, w.detail);
    if let Some(fix) = &w.fix {
        text.push_str(&format!("\nfix: {fix}"));
    }
    text.push_str(&format!("\nother way: {}", w.other_way));
    if !marked {
        text.push_str("\nThis is about the whole picture: no spot is marked.");
    }
    text.push_str(&format!("\nimage {}", path.display()));
    let data = json!({ "mode": "frame", "path": path, "warning": w, "marked": marked });
    let mut answer = ToolResponse::ok(data, text);
    crate::look::attach_pictures(&mut answer, input)?;
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spot_is_framed_without_covering_what_is_in_it() {
        let blank = || RgbaFrameBuffer {
            width: 200,
            height: 100,
            data: vec![0; 200 * 100 * 4],
        };
        let mut frame = blank();
        assert!(mark(&mut frame, [200, 100, 400, 200], 1000.0));
        let red = |frame: &RgbaFrameBuffer| frame.data.chunks(4).filter(|p| p[0] == 230).count();
        assert!(red(&frame) > 0);
        let inside = (40 * 200 + 80) * 4;
        assert_eq!(&frame.data[inside..inside + 4], [0; 4]);
        let mut frame = blank();
        assert!(!mark(&mut frame, [2000, 0, 10, 10], 1000.0));
        assert_eq!(red(&frame), 0);
    }
}
