//! Semantic timing parser and resolver shared by `kino-ops` and `kino-blocks`.
//!
//! Supports plain seconds (`1.5`, `"1.5s"`), frames (`"f12"`), musical beats and bars
//! (`"beat:4"`, `"bar:2+0.1"`), named cues (`"cue:drop"`), layer-relative anchors
//! (`"after:L1"`, `"with:L1+0.1"`), sequential fallback (`"after:0.2"`), and scene-end
//! offsets (`"end:-0.5"`).

use serde_json::Value;

use crate::GeomError;

/// Semantic timing anchor parsed from a number or string token.
#[derive(Debug, Clone, PartialEq)]
pub enum TimingAnchor {
    Seconds(f64),
    Frame(f64),
    Beat { beat: f64, offset: f64 },
    Bar { bar: f64, offset: f64 },
    Cue { name: String, offset: f64 },
    AfterLayer { id: String, offset: f64 },
    AfterLast(f64),
    WithLayer { id: String, offset: f64 },
    End(f64),
}

/// Minimal cue reference used by `TimingContext`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimingCue<'a> {
    pub name: &'a str,
    pub time: f64,
}

/// Resolved `[start, end]` span of a layer's animations.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimingSpan {
    pub start: f64,
    pub end: f64,
}

/// Scene context for resolving semantic timing anchors into seconds.
#[derive(Debug, Clone)]
pub struct TimingContext<'a> {
    pub scene_duration: f64,
    pub fps: f64,
    pub bpm: Option<f64>,
    pub beat_offset: f64,
    pub beats_per_bar: f64,
    pub cues: Vec<TimingCue<'a>>,
    pub last_end: f64,
    pub layer_spans: Vec<(&'a str, TimingSpan)>,
}

impl Default for TimingContext<'_> {
    fn default() -> Self {
        Self {
            scene_duration: 0.0,
            fps: 30.0,
            bpm: None,
            beat_offset: 0.0,
            beats_per_bar: 4.0,
            cues: Vec::new(),
            last_end: 0.0,
            layer_spans: Vec::new(),
        }
    }
}

fn round_ms(v: f64) -> f64 {
    (v.max(0.0) * 1000.0).round() / 1000.0
}

/// Split an optional trailing signed offset from a token body.
///
/// When `allow_plain_minus_int` is true (numeric tokens like `beat:4-0.5` or `bar:2-1`),
/// any trailing `+<num>` or `-<num>` is split. For identifier/name tokens (`after:<id>`,
/// `with:<id>`, `cue:<name>`), `-<digits>` without a decimal point, `s` suffix, or preceding
/// whitespace is kept intact as part of the identifier (so `layer-1`, `card-2`, `beat-1` work).
fn split_signed_offset(body: &str, allow_plain_minus_int: bool) -> (&str, f64) {
    let trimmed = body.trim();
    if let Some(pos) = trimmed.rfind(['+', '-'])
        && pos > 0
    {
        let sign = trimmed.as_bytes()[pos];
        let raw_off = trimmed[pos..].trim();
        let has_space_before = trimmed.as_bytes()[pos - 1].is_ascii_whitespace();
        let off_num_str = raw_off.trim_end_matches('s');
        let minus_looks_like_id = sign == b'-'
            && !allow_plain_minus_int
            && !has_space_before
            && !raw_off.ends_with('s')
            && !off_num_str.contains('.');
        if !minus_looks_like_id
            && let Ok(off) = off_num_str.parse::<f64>()
            && off.is_finite()
        {
            return (trimmed[..pos].trim(), off);
        }
    }
    (trimmed, 0.0)
}

/// Parse a JSON value (number or string token) into a `TimingAnchor`.
pub fn parse_at(raw: &Value) -> Result<TimingAnchor, GeomError> {
    if let Some(n) = raw.as_f64() {
        if n.is_finite() && n >= 0.0 {
            return Ok(TimingAnchor::Seconds(n));
        }
        return Err(GeomError::InvalidRange(format!("invalid time {n}")));
    }
    let Some(s) = raw.as_str() else {
        return Ok(TimingAnchor::Seconds(0.0));
    };
    parse_at_str(s)
}

/// Parse a string token into a `TimingAnchor`.
pub fn parse_at_str(raw: &str) -> Result<TimingAnchor, GeomError> {
    let s = raw.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("start") {
        return Ok(TimingAnchor::Seconds(0.0));
    }
    if let Some(rest) = s.strip_prefix("beat:") {
        let (base, offset) = split_signed_offset(rest, true);
        let beat = base
            .parse::<f64>()
            .map_err(|_| GeomError::InvalidRange(format!("invalid beat anchor \"{s}\"")))?;
        if !beat.is_finite() {
            return Err(GeomError::InvalidRange(format!(
                "invalid beat anchor \"{s}\""
            )));
        }
        return Ok(TimingAnchor::Beat { beat, offset });
    }
    if let Some(rest) = s.strip_prefix("bar:") {
        let (base, offset) = split_signed_offset(rest, true);
        let bar = base
            .parse::<f64>()
            .map_err(|_| GeomError::InvalidRange(format!("invalid bar anchor \"{s}\"")))?;
        if !bar.is_finite() {
            return Err(GeomError::InvalidRange(format!(
                "invalid bar anchor \"{s}\""
            )));
        }
        return Ok(TimingAnchor::Bar { bar, offset });
    }
    if let Some(rest) = s.strip_prefix("cue:") {
        let (name, offset) = split_signed_offset(rest, false);
        if name.is_empty() {
            return Err(GeomError::InvalidRange("empty cue name".to_string()));
        }
        return Ok(TimingAnchor::Cue {
            name: name.to_string(),
            offset,
        });
    }
    if let Some(rest) = s.strip_prefix("after:") {
        let trimmed = rest.trim();
        // Numeric `after:0.2` / `after:-0.1s` keeps backwards compatibility with `kino-blocks`.
        if let Ok(offset) = trimmed.trim_end_matches('s').parse::<f64>()
            && offset.is_finite()
        {
            return Ok(TimingAnchor::AfterLast(offset));
        }
        let (id, offset) = split_signed_offset(trimmed, false);
        if id.is_empty() {
            return Err(GeomError::InvalidRange(format!(
                "invalid after anchor \"{s}\""
            )));
        }
        return Ok(TimingAnchor::AfterLayer {
            id: id.to_string(),
            offset,
        });
    }
    if let Some(rest) = s.strip_prefix("with:") {
        let (id, offset) = split_signed_offset(rest, false);
        if id.is_empty() {
            return Err(GeomError::InvalidRange(format!(
                "invalid with anchor \"{s}\""
            )));
        }
        return Ok(TimingAnchor::WithLayer {
            id: id.to_string(),
            offset,
        });
    }
    if let Some(rest) = s.strip_prefix("end:") {
        let offset = rest
            .trim()
            .trim_end_matches('s')
            .parse::<f64>()
            .map_err(|_| GeomError::InvalidRange(format!("invalid end anchor \"{s}\"")))?;
        if !offset.is_finite() {
            return Err(GeomError::InvalidRange(format!(
                "invalid end anchor \"{s}\""
            )));
        }
        return Ok(TimingAnchor::End(offset));
    }
    // Frame tokens: "f12" or "F12"
    if let Some(rest) = s.strip_prefix('f').or_else(|| s.strip_prefix('F'))
        && !rest.is_empty()
        && let Ok(frame) = rest.trim().parse::<f64>()
        && frame.is_finite()
        && frame >= 0.0
    {
        return Ok(TimingAnchor::Frame(frame));
    }
    let trimmed = s.trim_end_matches('s');
    let secs = trimmed
        .parse::<f64>()
        .map_err(|_| GeomError::InvalidRange(format!("invalid timing anchor \"{s}\"")))?;
    if !secs.is_finite() || secs < 0.0 {
        return Err(GeomError::InvalidRange(format!("invalid time {secs}")));
    }
    Ok(TimingAnchor::Seconds(secs))
}

fn beat_to_seconds(beat_1_based: f64, ctx: &TimingContext<'_>) -> f64 {
    let beat_len = match ctx.bpm {
        Some(bpm) if bpm.is_finite() && bpm > 0.0 => 60.0 / bpm,
        _ => 0.5,
    };
    ctx.beat_offset + (beat_1_based - 1.0).max(0.0) * beat_len
}

/// Resolve a `TimingAnchor` into seconds (rounded to milliseconds, clamped `>= 0.0`).
pub fn resolve_at(anchor: &TimingAnchor, ctx: &TimingContext<'_>) -> f64 {
    let raw = match anchor {
        TimingAnchor::Seconds(s) => *s,
        TimingAnchor::Frame(f) => {
            let fps = if ctx.fps.is_finite() && ctx.fps > 0.0 {
                ctx.fps
            } else {
                30.0
            };
            *f / fps
        }
        TimingAnchor::Beat { beat, offset } => beat_to_seconds(*beat, ctx) + *offset,
        TimingAnchor::Bar { bar, offset } => {
            let bpb = if ctx.beats_per_bar.is_finite() && ctx.beats_per_bar > 0.0 {
                ctx.beats_per_bar
            } else {
                4.0
            };
            let beat = 1.0 + (*bar - 1.0).max(0.0) * bpb;
            beat_to_seconds(beat, ctx) + *offset
        }
        TimingAnchor::Cue { name, offset } => ctx
            .cues
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(name))
            .map(|c| c.time + *offset)
            .unwrap_or(ctx.last_end + *offset),
        TimingAnchor::AfterLayer { id, offset } => ctx
            .layer_spans
            .iter()
            .find(|(lid, _)| *lid == id.as_str())
            .map(|(_, span)| span.end + *offset)
            .unwrap_or(ctx.last_end + *offset),
        TimingAnchor::AfterLast(offset) => ctx.last_end + *offset,
        TimingAnchor::WithLayer { id, offset } => ctx
            .layer_spans
            .iter()
            .find(|(lid, _)| *lid == id.as_str())
            .map(|(_, span)| span.start + *offset)
            .unwrap_or(*offset),
        TimingAnchor::End(offset) => ctx.scene_duration + *offset,
    };
    round_ms(raw)
}

/// Convenience helper: parse a JSON `start`/`at` value and resolve it to seconds.
pub fn resolve_at_value(raw: &Value, ctx: &TimingContext<'_>) -> Result<f64, GeomError> {
    let anchor = parse_at(raw)?;
    Ok(resolve_at(&anchor, ctx))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_and_resolves_semantic_anchors() {
        let ctx = TimingContext {
            scene_duration: 10.0,
            fps: 30.0,
            bpm: Some(120.0),
            beat_offset: 0.25,
            beats_per_bar: 4.0,
            cues: vec![TimingCue {
                name: "drop",
                time: 4.5,
            }],
            last_end: 2.0,
            layer_spans: vec![(
                "L1",
                TimingSpan {
                    start: 1.0,
                    end: 2.4,
                },
            )],
        };

        assert_eq!(resolve_at_value(&json!(1.25), &ctx).unwrap(), 1.25);
        assert_eq!(resolve_at_value(&json!("1.5s"), &ctx).unwrap(), 1.5);
        assert_eq!(resolve_at_value(&json!("f15"), &ctx).unwrap(), 0.5);
        assert_eq!(resolve_at_value(&json!("beat:4"), &ctx).unwrap(), 1.75);
        assert_eq!(resolve_at_value(&json!("bar:2"), &ctx).unwrap(), 2.25);
        assert_eq!(resolve_at_value(&json!("cue:drop"), &ctx).unwrap(), 4.5);
        assert_eq!(resolve_at_value(&json!("cue:drop+0.1"), &ctx).unwrap(), 4.6);
        assert_eq!(resolve_at_value(&json!("after:L1"), &ctx).unwrap(), 2.4);
        assert_eq!(resolve_at_value(&json!("after:L1+0.1"), &ctx).unwrap(), 2.5);
        assert_eq!(resolve_at_value(&json!("after:0.3"), &ctx).unwrap(), 2.3);
        assert_eq!(resolve_at_value(&json!("with:L1+0.1"), &ctx).unwrap(), 1.1);
        assert_eq!(resolve_at_value(&json!("end:-0.5"), &ctx).unwrap(), 9.5);
    }

    #[test]
    fn preserves_hyphenated_ids_rejects_negative_strings_and_handles_fallbacks() {
        let ctx = TimingContext {
            scene_duration: 10.0,
            fps: 0.0,
            bpm: None,
            beat_offset: 0.0,
            beats_per_bar: 4.0,
            cues: vec![TimingCue {
                name: "beat-1",
                time: 3.2,
            }],
            last_end: 2.0,
            layer_spans: vec![
                (
                    "layer-1",
                    TimingSpan {
                        start: 1.0,
                        end: 2.4,
                    },
                ),
                (
                    "card-2",
                    TimingSpan {
                        start: 1.5,
                        end: 3.0,
                    },
                ),
            ],
        };

        // Hyphenated IDs ending in digits stay intact instead of splitting as `-1` / `-2`.
        assert_eq!(
            parse_at_str("after:layer-1").unwrap(),
            TimingAnchor::AfterLayer {
                id: "layer-1".to_string(),
                offset: 0.0
            }
        );
        assert_eq!(
            resolve_at_value(&json!("after:layer-1"), &ctx).unwrap(),
            2.4
        );
        assert_eq!(
            resolve_at_value(&json!("after:layer-1+0.1"), &ctx).unwrap(),
            2.5
        );
        assert_eq!(
            resolve_at_value(&json!("after:layer-1-0.1"), &ctx).unwrap(),
            2.3
        );
        assert_eq!(resolve_at_value(&json!("with:card-2"), &ctx).unwrap(), 1.5);
        assert_eq!(resolve_at_value(&json!("cue:beat-1"), &ctx).unwrap(), 3.2);
        assert_eq!(
            resolve_at_value(&json!("cue:beat-1+0.3"), &ctx).unwrap(),
            3.5
        );

        // Plain negative strings return Err just like negative numbers.
        assert!(parse_at_str("-1.0").is_err());
        assert!(parse_at_str("-0.5s").is_err());
        assert!(parse_at(&json!(-1.0)).is_err());

        // Edge-case fallbacks: missing cue -> last_end, unknown layer -> last_end / 0,
        // bpm: None -> 120bpm default (0.5s/beat), fps: 0 -> 30fps default.
        assert_eq!(resolve_at_value(&json!("cue:missing"), &ctx).unwrap(), 2.0);
        assert_eq!(
            resolve_at_value(&json!("after:unknown-9"), &ctx).unwrap(),
            2.0
        );
        assert_eq!(
            resolve_at_value(&json!("with:unknown-9+0.2"), &ctx).unwrap(),
            0.2
        );
        assert_eq!(resolve_at_value(&json!("beat:3"), &ctx).unwrap(), 1.0);
        assert_eq!(resolve_at_value(&json!("f15"), &ctx).unwrap(), 0.5);
    }
}
