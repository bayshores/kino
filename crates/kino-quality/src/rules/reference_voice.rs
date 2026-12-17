//! reference_range's voice row (`engine/quality/rules/reference.js`, the original): a voice before
//! the loudest change of the music. Most saved references have one, and no clip's own speech plays
//! there in the edit (the song's singer does not count: the edit's voice is its footage's). A
//! reference's voice is whisper's, which hears singing and speech alike. Advice only: whisper agreed
//! with hand notes on 3 of 5 measured references.

use kino_audio_plan::speech::speech_words;

use crate::check_view::CheckView;
use crate::types::{CheckContext, Finding, FixSpec, ReferenceSpec, Severity};

/// At least this many references need a measure before a row speaks (`RANGE_REFS`).
const RANGE_REFS: usize = 2;
/// More than this share of the measured references have a voice before their loudest change.
const VOICE_MAJORITY: f64 = 2.0 / 3.0;

/// `Math.round(value * 10) / 10` as JavaScript rounds (half up).
pub(crate) fn near(value: f64) -> f64 {
    (value * 10.0 + 0.5).floor() / 10.0 + 0.0
}

/// The references' voice numbers (`referenceRanges(...).voice`, `referenceCompare.js`).
struct VoiceRange<'r> {
    /// References that heard both a voice list and a loudest change.
    n: usize,
    /// Of those, the ones with a voice that starts before their loudest change.
    before: usize,
    /// The first such reference and its earliest voice start.
    example: Option<(&'r str, f64)>,
    /// References whose voice is still being measured.
    pending: usize,
}

fn voice_range(references: &[ReferenceSpec]) -> VoiceRange<'_> {
    let mut range = VoiceRange {
        n: 0,
        before: 0,
        example: None,
        pending: references.iter().filter(|r| r.heard_pending).count(),
    };
    for reference in references {
        let Some(heard) = reference.heard.as_ref() else {
            continue;
        };
        let (Some(voice), Some(change)) = (
            heard.voice.as_ref(),
            heard
                .change
                .as_ref()
                .and_then(|c| c.at)
                .filter(|at| at.is_finite()),
        ) else {
            continue;
        };
        range.n += 1;
        let first = voice
            .iter()
            .filter_map(|span| span.first().copied())
            .filter(|&from| from < change)
            .min_by(f64::total_cmp);
        if let Some(at) = first {
            range.before += 1;
            range.example.get_or_insert((reference.id.as_str(), at));
        }
    }
    range
}

/// The video's loudest song change, in scene seconds (`loudestChange`): a `song-` marker cue with
/// the biggest weight (fit_music; not the intro or outro), else the earliest `change` of the speech
/// entries (a music layer's saved song shape), so a hand-cut edit has one too.
fn loudest_change(view: &CheckView, ctx: &CheckContext<'_>) -> Option<f64> {
    let mut cues: Vec<(f64, f64)> = view
        .cues_of("marker")
        .into_iter()
        .filter(|cue| {
            cue.name.starts_with("song-")
                && !cue.name.starts_with("song-intro-")
                && !cue.name.starts_with("song-outro-")
        })
        .filter_map(|cue| cue.weight.filter(|w| w.is_finite()).map(|w| (w, cue.time)))
        .collect();
    cues.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.total_cmp(&b.1)));
    if let Some(&(_, time)) = cues.first() {
        return Some(time);
    }
    ctx.speech
        .iter()
        .filter_map(|entry| entry.change.as_ref().map(|c| c.time))
        .filter(|time| time.is_finite())
        .min_by(f64::total_cmp)
}

/// Whether a clip's own speech (a heard word, not a song) starts before `time` (`speechBefore`):
/// `Some(true)` or `Some(false)`, or `None` when a heard clip has no transcript yet.
fn speech_before(view: &CheckView, ctx: &CheckContext<'_>, time: f64) -> Option<bool> {
    let mut unknown = false;
    for entry in &ctx.speech {
        if entry.music {
            continue;
        }
        if entry.missing.as_deref().is_some_and(|m| !m.is_empty()) {
            unknown = true;
            continue;
        }
        let Some(transcript) = entry.transcript.as_ref() else {
            continue;
        };
        let Some(layer) = view.scene.layers.iter().find(|l| l.id == entry.layer_id) else {
            continue;
        };
        if speech_words(&view.scene, &[layer], transcript)
            .iter()
            .any(|word| !word.unclear && word.start < time)
        {
            return Some(true);
        }
    }
    if unknown { None } else { Some(false) }
}

/// The note while saved references still wait for their voice measure, as the original's
/// `ctx.note`: only where the row would be read (a loudest change to hold it to).
pub fn voice_pending_note(view: &CheckView, ctx: &CheckContext<'_>) -> Option<String> {
    let pending = voice_range(&ctx.range_refs).pending;
    if pending == 0 || loudest_change(view, ctx).is_none() {
        return None;
    }
    let verb = if pending == 1 { " is" } else { "s are" };
    Some(format!(
        "reference_range: {pending} saved reference{verb} not measured yet for a voice before the loudest change (measuring in the background); the next check includes it."
    ))
}

/// The voice row's finding, or none (`referenceRange`'s last part).
pub fn voice_row(view: &CheckView, ctx: &CheckContext<'_>) -> Option<Finding> {
    let change = loudest_change(view, ctx)?;
    let voice = voice_range(&ctx.range_refs);
    if voice.pending > 0
        || voice.n < RANGE_REFS
        || voice.before as f64 / voice.n as f64 <= VOICE_MAJORITY
        || speech_before(view, ctx, change) != Some(false)
    {
        return None;
    }
    let (example_id, example_at) = voice.example?;
    let scene = &view.scene_name;
    let waive = format!("waive_check {{code:\"reference_range\", target:\"{scene}\", reason}}");
    let at = near(change);
    // keep_line needs a layer at speed 1, so a slowed clip's line is named but never the call.
    let lines = &ctx.clip_lines;
    let usable: Vec<_> = lines.iter().filter(|line| !line.slowed).collect();
    let line = usable
        .iter()
        .find(|line| line.from < change)
        .or(usable.first())
        .copied();
    let shown = lines
        .iter()
        .take(3)
        .map(|line| {
            format!(
                "{} \"{}\" {}-{} s{}",
                line.layer,
                line.text.replace('"', "'"),
                line.from,
                line.to,
                if line.slowed { " (slowed)" } else { "" }
            )
        })
        .collect::<Vec<_>>()
        .join(" \u{b7} ");
    let fix = if let Some(line) = line {
        let quoted = serde_json::to_string(&line.text).unwrap_or_default();
        format!(
            "Your clips say {shown}: keep one before {at} s, edit {{ops:[{{op:\"keep_line\", layer:\"{}\", line:{quoted}}}]}}",
            line.layer
        )
    } else if !lines.is_empty() {
        format!(
            "Your clips say {shown}, only on slowed layers (keep_line needs speed 1): set one to speed 1, or find a line with library {{topic:\"footage\", search:\"<a spoken line>\"}}"
        )
    } else {
        "No clip kino transcribed says a line: find one, library {topic:\"footage\", search:\"<a spoken line>\"}".to_string()
    };
    Some(
        Finding::new(
            "reference_range",
            Severity::Info,
            format!(
                "{scene}: no clip's own speech plays before the loudest change at {at} s; {} of {} saved references have a voice there (whisper hears singing and speech alike).",
                voice.before, voice.n
            ),
        )
        .with_time(change)
        .with_measured(
            format!("no clip's own speech plays before the loudest change at {at} s"),
            format!(
                "{} of {} references have a voice there (sung or spoken; {example_id} at {} s)",
                voice.before,
                voice.n,
                near(example_at)
            ),
        )
        .with_fix(FixSpec::hint(format!(
            "{fix}, or keep the song alone: {waive}."
        ))),
    )
}
