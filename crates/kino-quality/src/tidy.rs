//! Numbers as a person writes them: 0.7, where the arithmetic says 0.7000000000000001. Every finding
//! and fix passes through here once, so no rule has to remember it.

use serde_json::{Number, Value};

use crate::types::{AutoFixSuggestion, Finding, FixSpec};

/// Decimals a number in a sentence keeps.
const SAID: usize = 3;
/// Decimals a value to apply keeps: far below a frame or a pixel, so a time stays on its frame.
const APPLIED: f64 = 1e6;

/// `text` with each number that has more than [`SAID`] decimals rounded to them, or to two digits
/// when it is smaller than that.
pub(crate) fn short_numbers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(|c: char| c.is_ascii_digit()) {
        let name = (rest[..at].chars().next_back()).or_else(|| out.chars().next_back());
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
        let whole = digits(rest);
        let decimals = (rest[whole..].strip_prefix('.')).map_or(0, digits);
        let long = whole + 1 + decimals;
        // Digits inside a name, a path or a version are not a measure.
        let word = |c: char| c.is_alphanumeric() || "_./\"".contains(c);
        let named =
            name.is_some_and(word) || rest[long.min(rest.len())..].starts_with(['.', '_', '/']);
        match rest
            .get(..long)
            .and_then(|number| number.parse::<f64>().ok())
        {
            Some(number) if decimals > SAID && !named => {
                let leading = if number > 0.0 && number < 0.01 {
                    (-number.log10()).floor().max(0.0) as usize + 2
                } else {
                    SAID
                };
                let said = format!("{number:.leading$}");
                out.push_str(said.trim_end_matches('0').trim_end_matches('.'));
                rest = &rest[long..];
            }
            _ => {
                let taken = whole + if decimals > 0 { 1 + decimals } else { 0 };
                out.push_str(&rest[..taken]);
                rest = &rest[taken..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Rounds the numbers in `value` that are not whole. A program's or a sound's code stays as it is.
fn short_values(value: &mut Value) {
    match value {
        Value::Number(number) if number.is_f64() => {
            let rounded = number.as_f64().map(|n| (n * APPLIED).round() / APPLIED);
            if let Some(rounded) = rounded.and_then(Number::from_f64) {
                *number = rounded;
            }
        }
        Value::Array(list) => list.iter_mut().for_each(short_values),
        Value::Object(map) => map.values_mut().for_each(short_values),
        _ => {}
    }
}

fn short_fix(fix: &mut FixSpec) {
    if let FixSpec::Hint { text, .. } = fix {
        *text = short_numbers(text);
    }
    if let Ok(mut value) = serde_json::to_value(&*fix) {
        short_values(&mut value);
        if let Ok(rounded) = serde_json::from_value(value) {
            *fix = rounded;
        }
    }
}

pub(crate) fn finding(found: &mut Finding) {
    found.message = short_numbers(&found.message);
    for text in [&mut found.measured, &mut found.required] {
        *text = text.as_deref().map(short_numbers);
    }
    if let Some(fix) = &mut found.fix {
        short_fix(fix);
    }
}

pub(crate) fn suggestion(made: &mut AutoFixSuggestion) {
    made.hint = made.hint.as_deref().map(short_numbers);
    made.ops.iter_mut().for_each(short_values);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_lose_their_float_tail_and_names_keep_theirs() {
        let said = |text: &str| short_numbers(text);
        assert_eq!(said("(within 0.7000000000000001 s)"), "(within 0.7 s)");
        assert_eq!(
            said("12.345678x at 3.25 s, 40 px."),
            "12.346x at 3.25 s, 40 px."
        );
        assert_eq!(said("0.00042317 of it"), "0.00042 of it");
        assert_eq!(said("take_1.23456789.mp4"), "take_1.23456789.mp4");
        let mut fix = FixSpec::Move {
            item_id: "a".to_string(),
            dx: 0.1 + 0.2,
            dy: 104.0 / 30.0,
            auto: true,
            why: None,
        };
        short_fix(&mut fix);
        assert!(
            matches!(fix, FixSpec::Move { dx, dy, .. } if dx == 0.3 && dy == 3.466667),
            "{fix:?}"
        );
    }
}
