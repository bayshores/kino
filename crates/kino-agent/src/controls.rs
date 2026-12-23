//! Per-video checkpoint controls (`brief.controls`): validates and stores whether each stop
//! waits for the user or proceeds (`{stops}`), from what length each
//! stop is asked ({skipUnder}), and the person's words that let a stop ask less ({quote}). The
//! board gate (order.rs) reads stops.board and skipUnder.board.
//! Plain functions over JSON; nothing is read or written here.

use serde_json::{Map, Value, json};

use crate::brief_save::Refusal;

/// The stops, and the brief's questions (asked before the brief is settled).
const CONTROL_STOPS: [&str; 5] = ["questions", "board", "rough", "color", "sound"];
/// The stops a skip-under length applies to.
const SKIP_STOPS: [&str; 4] = ["board", "rough", "color", "sound"];
/// The skip-under length each stop has without a control (the original's CONTROL_SKIP_DEFAULTS).
const SKIP_DEFAULTS: [(&str, f64); 4] = [
    ("board", 8.0),
    ("rough", 15.0),
    ("color", 15.0),
    ("sound", 15.0),
];
const SKIP_MAX: f64 = 3600.0;
const QUOTE_LIMIT: usize = 120;

fn how() -> String {
    format!(
        "controls takes {} (\"wait\" or \"go\"), skip_under ({{board:30}}, seconds) and quote (the person's words); null removes one.",
        CONTROL_STOPS.join(", ")
    )
}

fn bad(message: impl AsRef<str>) -> Refusal {
    Refusal::new("bad_input", format!("{} {}", message.as_ref(), how())).with(
        "example",
        json!({ "controls": { "rough": "go", "quote": "<their exact words>" } }),
    )
}

/// Extracts a safe non-negative whole number of seconds from JSON.
fn whole(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .filter(|n| n.is_finite() && n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0)
}

/// The controls sent, merged over the saved ones (the original's cleanControls), as
/// {stops, skipUnder, quote}; None for null. Refused when a value is not one kino takes, or when
/// it asks the person less (`asks_less`) without their quote.
pub(crate) fn clean_controls(sent: &Value, current: &Value) -> Result<Option<Value>, Refusal> {
    if sent.is_null() {
        return Ok(None);
    }
    let Some(obj) = sent.as_object() else {
        return Err(bad("controls is an object."));
    };
    let extra: Vec<&str> = obj
        .keys()
        .map(String::as_str)
        .filter(|k| !CONTROL_STOPS.contains(k) && *k != "skip_under" && *k != "quote")
        .collect();
    if !extra.is_empty() {
        return Err(bad(format!("controls has no {}.", extra.join(", "))));
    }
    let mut stops = current["stops"].as_object().cloned().unwrap_or_default();
    let mut skip_under = current["skipUnder"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let quote = current["quote"].clone();
    for stop in CONTROL_STOPS {
        let Some(value) = obj.get(stop) else { continue };
        if value.is_null() {
            stops.remove(stop);
            continue;
        }
        if value != "wait" && value != "go" {
            return Err(bad(format!(
                "controls.{stop} is \"wait\" or \"go\" (it has {value})."
            )));
        }
        stops.insert(stop.to_string(), value.clone());
    }
    match obj.get("skip_under") {
        None => {}
        Some(Value::Null) => skip_under = Map::new(),
        Some(Value::Object(lengths)) => {
            for (stop, value) in lengths {
                if !SKIP_STOPS.contains(&stop.as_str()) {
                    return Err(bad(format!(
                        "controls.skip_under has no {stop}; it takes {}.",
                        SKIP_STOPS.join(", ")
                    )));
                }
                if value.is_null() {
                    skip_under.remove(stop);
                    continue;
                }
                if whole(value).is_none_or(|s| !(0.0..=SKIP_MAX).contains(&s)) {
                    return Err(bad(format!(
                        "controls.skip_under.{stop} is whole seconds, 0 to {SKIP_MAX} (it has {value})."
                    )));
                }
                skip_under.insert(stop.clone(), value.clone());
            }
        }
        Some(_) => return Err(bad("controls.skip_under is {board:30}: seconds per stop.")),
    }
    let sent_quote = obj.get("quote").filter(|q| !q.is_null());
    if let Some(words) = sent_quote {
        let ok = words
            .as_str()
            .map(str::trim)
            .is_some_and(|q| !q.is_empty() && q.encode_utf16().count() <= QUOTE_LIMIT);
        if !ok {
            return Err(bad(format!(
                "controls.quote is the person's words, 1 to {QUOTE_LIMIT} characters."
            )));
        }
    }
    // Asking the person less is their call: their words, copied from the chat, go with it.
    let words = sent_quote
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|q| !q.is_empty());
    let mut next = json!({ "stops": stops, "skipUnder": skip_under, "quote": quote });
    if asks_less(&next, current) {
        let Some(words) = words else {
            return Err(quote_needed(sent.clone()));
        };
        next["quote"] = json!(words);
    }
    Ok(Some(next))
}

/// Whether `next` stops for the person less often than `saved`: a stop now on "go", a saved
/// "wait" taken away (Auto mode would then pass it), or a stop skipped in longer videos.
fn asks_less(next: &Value, saved: &Value) -> bool {
    let fewer_stops = CONTROL_STOPS.iter().any(|stop| {
        let (now, before) = (&next["stops"][*stop], &saved["stops"][*stop]);
        now != before && (now == "go" || (before == "wait" && now.is_null()))
    });
    let longer_skip = SKIP_DEFAULTS.iter().any(|(stop, default)| {
        let under = |controls| skip_seconds(controls, stop).unwrap_or(*default);
        under(next) > under(saved)
    });
    fewer_stops || longer_skip
}

/// The refusal of a change that asks the person less without their words; `example` is the
/// change as it was sent.
fn quote_needed(mut example: Value) -> Refusal {
    example["quote"] = json!("<their exact words>");
    Refusal::new("quote_needed", "These controls ask the person less (a stop set to \"go\", their \"wait\" taken away, or a longer skip_under), so they need quote: the person's exact words from the chat. If they did not say it, leave the stop on \"wait\".")
        .with("example", json!({ "controls": example }))
}

/// The saved controls with no values left are no controls.
pub(crate) fn has_controls(controls: &Value) -> bool {
    controls["stops"].as_object().is_some_and(|s| !s.is_empty())
        || controls["skipUnder"]
            .as_object()
            .is_some_and(|s| !s.is_empty())
}

/// What a save of controls changes (the original's briefChanges for controls): None when
/// nothing changes, Some(None) to remove them, Some(Some(controls)) for the new ones.
pub(crate) fn controls_change(
    sent: &Value,
    current: &Value,
) -> Result<Option<Option<Value>>, Refusal> {
    let next = clean_controls(sent, current)?;
    // null takes every control away and has no place for a quote: the refusal shows each "wait"
    // as its own null, with the quote beside it.
    if next.is_none() && asks_less(&Value::Null, current) {
        let mut example = Map::new();
        for stop in CONTROL_STOPS {
            if !current["stops"][stop].is_null() {
                example.insert(stop.to_string(), Value::Null);
            }
        }
        if !current["skipUnder"].is_null() {
            example.insert("skip_under".to_string(), Value::Null);
        }
        return Err(quote_needed(Value::Object(example)));
    }
    let plain = |value: Option<&Value>| {
        value
            .filter(|v| has_controls(v))
            .map(|v| (v["stops"].clone(), v["skipUnder"].clone()))
    };
    let quote_of = |value: Option<&Value>| value.map_or(Value::Null, |v| v["quote"].clone());
    let saved = Some(current).filter(|c| c.is_object());
    if plain(next.as_ref()) == plain(saved) && quote_of(next.as_ref()) == quote_of(saved) {
        return Ok(None);
    }
    Ok(Some(next.filter(has_controls)))
}

fn skip_seconds(controls: &Value, stop: &str) -> Option<f64> {
    whole(&controls["skipUnder"][stop])
}

/// The status line for a video with controls (the original's controlsLine), else None:
/// "controls (you): rough go · skip board under 30 s".
pub(crate) fn controls_line(controls: &Value) -> Option<String> {
    if !has_controls(controls) {
        return None;
    }
    let mut parts: Vec<String> = CONTROL_STOPS
        .iter()
        .filter_map(|stop| {
            controls["stops"][*stop]
                .as_str()
                .map(|value| format!("{stop} {value}"))
        })
        .collect();
    for stop in SKIP_STOPS {
        if let Some(seconds) = skip_seconds(controls, stop) {
            parts.push(format!("skip {stop} under {seconds} s"));
        }
    }
    Some(format!("controls (you): {}", parts.join(" \u{b7} ")))
}

/// The receipt line of a save (the original's skippedLine): the steps the controls now pass
/// without the person, or None. A skip_under longer than the video reads as skipped.
pub(crate) fn skipped_line(controls: &Value, seconds: f64) -> Option<String> {
    if !has_controls(controls) {
        return None;
    }
    let going: Vec<&str> = CONTROL_STOPS
        .iter()
        .copied()
        .filter(|stop| controls["stops"][*stop] == "go")
        .collect();
    let mut parts: Vec<String> = going.iter().map(|stop| format!("{stop} (go on)")).collect();
    for stop in SKIP_STOPS {
        if !going.contains(&stop)
            && let Some(under) = skip_seconds(controls, stop).filter(|s| *s > seconds)
        {
            parts.push(format!("{stop} (under {under} s)"));
        }
    }
    (!parts.is_empty()).then(|| format!("skipped for this video: {}", parts.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_that_ask_less_need_the_persons_words_and_are_stored_as_stops_and_lengths() {
        let none = Value::Null;
        let refused = clean_controls(&json!({ "rough": "go" }), &none).unwrap_err();
        assert_eq!(refused.code, "quote_needed");
        assert_eq!(
            refused.details["example"]["controls"]["quote"],
            "<their exact words>"
        );
        let wrong = clean_controls(&json!({ "pace": "fast" }), &none).unwrap_err();
        assert!(wrong.message.starts_with(
            "controls has no pace. controls takes questions, board, rough, color, sound"
        ));
        // Asking more needs no quote; a shorter skip_under than the default asks more.
        let more = clean_controls(
            &json!({ "board": "wait", "skip_under": { "board": 4 } }),
            &none,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            more,
            json!({ "stops": { "board": "wait" }, "skipUnder": { "board": 4 }, "quote": null })
        );
        let less = json!({ "rough": "go", "skip_under": { "board": 30 }, "quote": " just go " });
        let saved = clean_controls(&less, &none).unwrap().unwrap();
        assert_eq!(saved["quote"], "just go");
        assert_eq!(
            controls_line(&saved).unwrap(),
            "controls (you): rough go \u{b7} skip board under 30 s"
        );
        assert_eq!(
            skipped_line(&saved, 12.0).unwrap(),
            "skipped for this video: rough (go on), board (under 30 s)"
        );
        // The same controls again change nothing; null removes them.
        assert_eq!(controls_change(&less, &saved).unwrap(), None);
        assert_eq!(controls_change(&Value::Null, &saved).unwrap(), Some(None));
        // Taking away a "wait" they asked for needs their words too, one stop or all at once.
        for sent in [json!({ "board": null }), Value::Null] {
            let refused = controls_change(&sent, &json!({ "stops": { "board": "wait" } }));
            let refused = refused.unwrap_err();
            assert_eq!(refused.code, "quote_needed");
            assert_eq!(
                refused.details["example"]["controls"],
                json!({ "board": null, "quote": "<their exact words>" })
            );
        }
        let said = json!({ "board": null, "quote": "no need to wait" });
        let waits = json!({ "stops": { "board": "wait" } });
        assert_eq!(controls_change(&said, &waits).unwrap(), Some(None));
    }
}
