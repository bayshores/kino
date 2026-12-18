//! A line keep_line leveled (its voiceLevel), measured in the scene's mix as the render plays it,
//! ported from `backend/line-peak.mjs` (capLinePeak, applyLinePeak) and service-edit-ops.mjs
//! capKeptLinePeak. When the lifted line sends the mix over the master limiter's ceiling there
//! (render loudness "off"; the "auto" gain is printed beside it), the line comes down by its
//! share of the peak, (ceiling - rest) / (mix - rest) on the measured peaks (the rule place_sounds
//! uses), and the mix is measured again. The mix is the one check and look keep
//! (`mix_peaks_of`), so a later check reads it without measuring again. Nothing is drawn or
//! encoded.

use kino_audio_plan::peaks::{
    LIMITER_CEILING_DB, LineLowered, LinePeak, js_round, line_peak_cut, line_peak_text, peak_over,
};
use kino_audio_plan::{DefaultTextMeasurer, KeepLineOp, KeepLineReceipt};
use kino_schema::{Document, Scene};
use serde_json::{Map, Value};

use crate::AgentService;

/// The peak of `scene`'s mix from `start` to `end` (scene seconds) with the line on `ids` lifted,
/// lowering their voiceLevel (in `scene`) when that peak passes the limiter's ceiling
/// (`capLinePeak`). `None` when nothing is heard there or a sound cannot be read.
async fn cap_line_peak(
    svc: &AgentService,
    scene: &mut Scene,
    ids: &[String],
    start: f64,
    end: f64,
    gain_stage: bool,
) -> Option<LinePeak> {
    let first = crate::mix_peaks::mix_peaks_of(svc, scene, false, &[]).await?;
    let peak = peak_over(&first.windows, start, end)?;
    let auto_db = first.auto.as_ref().map_or(0.0, |auto| auto.gain_db);
    let result = LinePeak {
        peak_dbfs: peak,
        auto_db,
        ceiling_dbfs: LIMITER_CEILING_DB,
        lowered: None,
        rest: None,
        limiter_db: None,
    };
    // The ceiling with render loudness "off". The "auto" gain is not chased: it is one gain for
    // the whole mix, chosen from the mix itself and held by its peaks, so a lowered line only
    // raises it. The receipt prints it.
    if peak.partial_cmp(&LIMITER_CEILING_DB) != Some(std::cmp::Ordering::Greater) {
        return Some(result);
    }
    // A gain stage this line took (keep_line way "gain") is asked to stay, the master limiter after
    // it: the line is not lowered, and the receipt says how far the limiter works there.
    if gain_stage {
        return Some(LinePeak {
            limiter_db: Some(js_round(peak - LIMITER_CEILING_DB, 1)),
            ..result
        });
    }
    let lifted: Vec<usize> = (0..scene.layers.len())
        .filter(|&i| {
            let layer = &scene.layers[i];
            ids.contains(&layer.id) && layer.voice_level.is_some_and(f64::is_finite)
        })
        .collect();
    let Some(&first_lifted) = lifted.first() else {
        return Some(result);
    };
    let until = scene.duration.min(end + 0.1);
    let rest = crate::mix_peaks::rest_windows(svc, scene, ids, until).await?;
    let rest = peak_over(&rest, start, end);
    let Some(db) = line_peak_cut(peak, rest, LIMITER_CEILING_DB) else {
        return Some(LinePeak { rest, ..result });
    };
    let from = scene.layers[first_lifted].voice_level.unwrap_or(0.0);
    for &i in &lifted {
        let level = scene.layers[i].voice_level.unwrap_or(0.0);
        scene.layers[i].voice_level = Some(js_round((level + db).max(-60.0), 1));
    }
    let to = scene.layers[first_lifted].voice_level.unwrap_or(0.0);
    let after = crate::mix_peaks::mix_peaks_of(svc, scene, false, &[]).await;
    Some(LinePeak {
        peak_dbfs: after
            .as_ref()
            .and_then(|mix| peak_over(&mix.windows, start, end))
            .unwrap_or(peak),
        auto_db: after
            .as_ref()
            .and_then(|mix| mix.auto.as_ref())
            .map_or(0.0, |auto| auto.gain_db),
        lowered: Some(LineLowered {
            db,
            from,
            to,
            before_dbfs: peak,
        }),
        ..result
    })
}

/// After a keep_line in `doc` (as it was `before`, sent as `op`): its leveled line measured in the
/// scene's mix, brought down when its lift sends the mix over the limiter there, and the
/// receipt's ways line (or a note) given the peak (`capKeptLinePeak`). Not measured (a sound that
/// cannot be read): the receipt keeps the loudness stand-in.
pub(crate) async fn cap_kept_line(
    svc: &AgentService,
    before: &Document,
    doc: &mut Document,
    op: &Value,
    report: Option<&mut Value>,
) {
    let Some(report) = report.and_then(|r| r.get_mut("report")) else {
        return;
    };
    let (Some(scene_id), Some(layer_id)) = (
        op.get("sceneId").and_then(Value::as_str),
        op.get("layerId").and_then(Value::as_str),
    ) else {
        return;
    };
    let Some(index) = doc.scenes.iter().position(|s| s.id == scene_id) else {
        return;
    };
    let (Some(start), Some(end)) = (report["scene"][0].as_f64(), report["scene"][1].as_f64())
    else {
        return;
    };
    let mut scene = doc.scenes[index].clone();
    let Some(layer) = scene.layers.iter().find(|l| l.id == layer_id) else {
        return;
    };
    let ids: Vec<String> = kino_audio_plan::speech_pieces(&scene, layer)
        .into_iter()
        .filter(|piece| piece.voice_level.is_some_and(f64::is_finite))
        .map(|piece| piece.id.clone())
        .collect();
    if ids.is_empty() {
        return;
    }
    let gain_stage = report["way"] == "gain";
    let Some(peak) = cap_line_peak(svc, &mut scene, &ids, start, end, gain_stage).await else {
        return;
    };
    if peak.lowered.is_some() {
        doc.scenes[index] = scene;
    }
    apply_line_peak(report, &peak, || kept_receipt(before, op));
}

/// The keep_line receipt as the op made it, with the ways it measured (they are not in the
/// stored receipt): the op applied again to the document as it was. Asked only when the cap
/// lowers a line.
fn kept_receipt(before: &Document, op: &Value) -> Option<KeepLineReceipt> {
    let fields: &Map<String, Value> = op.as_object()?;
    let mut parsed: KeepLineOp = serde_json::from_value(op.clone()).ok()?;
    if fields.get("duckId").is_some_and(Value::is_null)
        || fields.get("duck").and_then(Value::as_bool) == Some(false)
    {
        parsed.duck_none = true;
    }
    let mut again = before.clone();
    kino_audio_plan::apply_keep_line(&mut again, &parsed, &DefaultTextMeasurer).ok()
}

/// Writes `peak` into keep_line's receipt (`applyLinePeak`): peak, the ways line (or a note), and
/// the line's level moved by a lowering, so the level printed is the level it renders at.
/// `made` gives the receipt as the op made it, for the ways it measured.
fn apply_line_peak(
    report: &mut Value,
    peak: &LinePeak,
    made: impl FnOnce() -> Option<KeepLineReceipt>,
) {
    let placed = report["mix"]["line"].as_f64();
    if let Some(lowered) = &peak.lowered
        && let Ok(mut receipt) = serde_json::from_value::<KeepLineReceipt>(report.clone())
    {
        // The ways the op measured, when it made the same notes (their places name the ways').
        receipt.levels_link = made()
            .filter(|again| again.notes == receipt.notes)
            .and_then(|again| again.levels_link);
        kino_audio_plan::lower_kept_line(&mut receipt, lowered.db);
        if let Ok(Value::Object(lowered)) = serde_json::to_value(&receipt)
            && let Some(object) = report.as_object_mut()
        {
            for (key, value) in lowered {
                object.insert(key, value);
            }
        }
    }
    // A receipt the lowering could not rewrite still gets its line level moved.
    if let (Some(lowered), Some(placed)) = (&peak.lowered, placed)
        && report["mix"]["line"].as_f64() == Some(placed)
    {
        report["mix"]["line"] = serde_json::json!(js_round(placed + lowered.db, 1));
    }
    report["peak"] = peak.to_json();
    let text = line_peak_text(peak);
    match report["ways"].as_str() {
        Some(ways) if !ways.is_empty() => {
            report["ways"] = Value::String(format!("{ways} · {text}"))
        }
        _ => match report["notes"].as_array_mut() {
            Some(notes) => notes.push(Value::String(text)),
            None => report["notes"] = Value::Array(vec![Value::String(text)]),
        },
    }
}
