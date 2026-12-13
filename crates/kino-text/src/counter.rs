//! Counter number formatting, stepping arithmetic, and easing schedule solver.
//!
//! Ported 1:1 from `engine/counterFormat.js`, `engine/counter.js`, and
//! `engine/counterSchedule.js`.

use serde::{Deserialize, Serialize};

use crate::easing::{Easing, easing_at, easing_breakpoints};

/// Maximum decimal places preserved by a Counter (`MAX_COUNTER_DECIMALS = 10`).
pub const MAX_COUNTER_DECIMALS: usize = 10;

/// Largest absolute value a Counter counts to or steps by (`1e12`).
pub const MAX_COUNTER_VALUE: f64 = 1e12;

/// Smallest positive step (`1e-10`).
pub const MIN_COUNTER_STEP: f64 = 1e-10;

/// Maximum number of steps in one Counter (`1e15`).
pub const MAX_COUNTER_STEPS: f64 = 1e15;

/// Default duration of a new Counter in seconds.
pub const DEFAULT_COUNTER_SECONDS: f64 = 1.0;

/// Default count distance from the starting number.
pub const DEFAULT_COUNTER_DISTANCE: f64 = 100.0;

/// Floating-point tolerance for whole-step boundaries (`1e-9`).
/// Prevents `0.1 * 30` (`3.0000000000000004`) from losing or gaining a step.
pub const STEP_TOLERANCE: f64 = 1e-9;

/// Minimum counter duration used in schedule timing.
const SHORTEST_DURATION: f64 = 1e-6;
const TURN_SAMPLES: usize = 1024;
const SEARCH_STEPS: usize = 60;

/// Parsed format of a number inside a text layer (`counterFormat.js`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CounterFormat {
    /// Parsed numeric value (signed).
    pub value: f64,
    /// Text before the number, with any sign removed.
    pub prefix: String,
    /// Text after the number.
    pub suffix: String,
    /// UTF-8 byte offset inside `prefix` where the sign is inserted.
    pub sign_at: usize,
    /// Minus sign string (`"-"` or typographic `"\u{2212}"`).
    pub minus: String,
    /// True if positive numbers show `"+"`.
    pub plus: bool,
    /// Thousands separator (`","`, `"."`, `" "`, `"\u{00a0}"`, `"\u{202f}"`, or `""`).
    pub separator: String,
    /// Minimum digits in the integer part (`0` for `.5`, `4` for `0042`, `1` otherwise).
    pub min_digits: usize,
    /// Digits after the decimal point (clamped to `0..=MAX_COUNTER_DECIMALS`).
    pub decimals: usize,
}

/// Default plain counter format (`"0"`).
pub fn plain_counter_format(decimals: usize) -> CounterFormat {
    CounterFormat {
        value: 0.0,
        prefix: String::new(),
        suffix: String::new(),
        sign_at: 0,
        minus: "-".to_string(),
        plus: false,
        separator: String::new(),
        min_digits: 1,
        decimals: decimals.min(MAX_COUNTER_DECIMALS),
    }
}

fn is_minus_char(ch: char) -> bool {
    ch == '-' || ch == '\u{2212}'
}

fn is_sign_char(ch: char) -> bool {
    ch == '+' || is_minus_char(ch)
}

fn is_currency_symbol(ch: char) -> bool {
    // Matches Unicode General Category Sc (Currency_Symbol) used by /\p{Sc}+$/u.
    matches!(
        ch as u32,
        0x0024
            | 0x00A2..=0x00A5
            | 0x058F
            | 0x060B
            | 0x07FE..=0x07FF
            | 0x09F2..=0x09F3
            | 0x09FB
            | 0x0AF1
            | 0x0BF9
            | 0x0E3F
            | 0x17DB
            | 0x20A0..=0x20C0
            | 0xA838
            | 0xFDFC
            | 0xFE69
            | 0xFF04
            | 0xFFE0..=0xFFE1
            | 0xFFE5..=0xFFE6
            | 0x11FDD..=0x11FE0
            | 0x1E2FF
            | 0x1ECB0
    )
}

fn sign_allowed(prefix: &str, byte_idx: usize) -> bool {
    if byte_idx == 0 {
        return true;
    }
    match prefix[..byte_idx].chars().next_back() {
        None => true,
        Some(prev) => !prev.is_alphanumeric(),
    }
}

struct ReadNumber {
    whole: String,
    fraction: String,
    separator: String,
    byte_len: usize,
}

fn is_group_separator(ch: char) -> bool {
    matches!(ch, ',' | ' ' | '\u{00a0}' | '\u{202f}')
}

fn read_number(rest: &str) -> ReadNumber {
    let bytes = rest.as_bytes();

    // 1. Fraction-only: /^\.(\d+)/
    if bytes.first() == Some(&b'.') {
        let mut end = 1usize;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        return ReadNumber {
            whole: String::new(),
            fraction: rest[1..end].to_string(),
            separator: String::new(),
            byte_len: end,
        };
    }

    // 2. Grouped by comma/space/NBSP/NNBSP: /^(\d{1,3})(?:([, \u00a0\u202f])\d{3})+(?!\d)/
    let mut lead_digits = 0usize;
    while lead_digits < bytes.len() && bytes[lead_digits].is_ascii_digit() {
        lead_digits += 1;
    }
    if (1..=3).contains(&lead_digits) {
        if let Some(sep) = rest[lead_digits..].chars().next() {
            if is_group_separator(sep) {
                let sep_len = sep.len_utf8();
                let mut pos = lead_digits;
                let mut group_count = 0usize;
                while rest[pos..].starts_with(sep) {
                    let after_sep = pos + sep_len;
                    if after_sep + 3 <= bytes.len()
                        && bytes[after_sep..after_sep + 3]
                            .iter()
                            .all(|b| b.is_ascii_digit())
                        && !bytes
                            .get(after_sep + 3)
                            .is_some_and(|b| b.is_ascii_digit())
                    {
                        pos = after_sep + 3;
                        group_count += 1;
                    } else {
                        break;
                    }
                }
                if group_count > 0 {
                    let whole: String = rest[..pos]
                        .chars()
                        .filter(|c| c.is_ascii_digit())
                        .collect();
                    let mut frac = String::new();
                    let mut total_len = pos;
                    if bytes.get(pos) == Some(&b'.')
                        && bytes.get(pos + 1).is_some_and(|b| b.is_ascii_digit())
                    {
                        let mut fend = pos + 1;
                        while fend < bytes.len() && bytes[fend].is_ascii_digit() {
                            fend += 1;
                        }
                        frac = rest[pos + 1..fend].to_string();
                        total_len = fend;
                    }
                    return ReadNumber {
                        whole,
                        fraction: frac,
                        separator: sep.to_string(),
                        byte_len: total_len,
                    };
                }
            }
        }
    }

    // 3. Dot thousands groups:
    // - Two or more dot groups: "1.234.567" (lead 1..=3 digits)
    // - Single dot group: "1.234" where first digit is 1..=9 (not "0.125")
    if (1..=3).contains(&lead_digits) && bytes.get(lead_digits) == Some(&b'.') {
        let mut pos = lead_digits;
        let mut dot_groups = 0usize;
        while bytes.get(pos) == Some(&b'.') {
            let after = pos + 1;
            if after + 3 <= bytes.len()
                && bytes[after..after + 3].iter().all(|b| b.is_ascii_digit())
                && !bytes.get(after + 3).is_some_and(|b| b.is_ascii_digit())
            {
                pos = after + 3;
                dot_groups += 1;
            } else {
                break;
            }
        }
        let valid_dot_grouping =
            dot_groups >= 2 || (dot_groups == 1 && bytes[0] != b'0');
        if valid_dot_grouping {
            let whole: String = rest[..pos]
                .chars()
                .filter(|c| c.is_ascii_digit())
                .collect();
            return ReadNumber {
                whole,
                fraction: String::new(),
                separator: ".".to_string(),
                byte_len: pos,
            };
        }
    }

    // 4. Plain integer or decimal: /^(\d+)(?:\.(\d+))?/
    let mut end = lead_digits;
    let mut frac = String::new();
    if bytes.get(end) == Some(&b'.')
        && bytes.get(end + 1).is_some_and(|b| b.is_ascii_digit())
    {
        let mut fend = end + 1;
        while fend < bytes.len() && bytes[fend].is_ascii_digit() {
            fend += 1;
        }
        frac = rest[end + 1..fend].to_string();
        end = fend;
    }
    ReadNumber {
        whole: rest[..lead_digits].to_string(),
        fraction: frac,
        separator: String::new(),
        byte_len: end,
    }
}

/// Parses the first number in `text` into a `CounterFormat`, or `None` if `text` has no digits.
///
/// Mirrors `parseCounterText` in `engine/counterFormat.js`.
pub fn parse_counter_text(text: &str) -> Option<CounterFormat> {
    // Find first ASCII digit or '.' followed by an ASCII digit.
    let bytes = text.as_bytes();
    let mut found_idx: Option<usize> = None;
    for i in 0..bytes.len() {
        if bytes[i].is_ascii_digit()
            || (bytes[i] == b'.' && bytes.get(i + 1).is_some_and(|b| b.is_ascii_digit()))
        {
            found_idx = Some(i);
            break;
        }
    }
    let start = found_idx?;
    let number = read_number(&text[start..]);
    let mut prefix = text[..start].to_string();
    let suffix = text[start + number.byte_len..].to_string();

    let mut sign: Option<char> = None;
    let sign_at: usize;

    let last_char_pos = prefix.char_indices().next_back();
    if let Some((last_idx, last_ch)) = last_char_pos {
        if is_sign_char(last_ch) && sign_allowed(&prefix, last_idx) {
            sign = Some(last_ch);
            prefix.truncate(last_idx);
            sign_at = prefix.len();
        } else {
            // Check for trailing currency run immediately before the digits (e.g. "-$5").
            let mut currency_start = prefix.len();
            for (ci, ch) in prefix.char_indices().rev() {
                if is_currency_symbol(ch) {
                    currency_start = ci;
                } else {
                    break;
                }
            }
            if currency_start < prefix.len() {
                if let Some((before_idx, before_ch)) = prefix[..currency_start].char_indices().next_back() {
                    if is_sign_char(before_ch) && sign_allowed(&prefix, before_idx) {
                        sign = Some(before_ch);
                        prefix.remove(before_idx);
                        sign_at = before_idx;
                    } else {
                        sign_at = currency_start;
                    }
                } else {
                    sign_at = currency_start;
                }
            } else {
                sign_at = prefix.len();
            }
        }
    } else {
        sign_at = 0;
    }

    let whole_str = if number.whole.is_empty() {
        "0"
    } else {
        number.whole.as_str()
    };
    let frac_str = if number.fraction.is_empty() {
        "0"
    } else {
        number.fraction.as_str()
    };
    let magnitude: f64 = format!("{whole_str}.{frac_str}").parse().unwrap_or(0.0);
    let is_neg = sign.is_some_and(is_minus_char);
    let value = if is_neg && magnitude != 0.0 {
        -magnitude
    } else {
        magnitude
    };

    let zero_padded = number.whole.len() > 1 && number.whole.starts_with('0');
    let min_digits = if zero_padded {
        number.whole.len()
    } else if !number.whole.is_empty() {
        1
    } else {
        0
    };

    Some(CounterFormat {
        value,
        prefix,
        suffix,
        sign_at,
        minus: sign
            .filter(|&c| is_minus_char(c))
            .map_or_else(|| "-".to_string(), |c| c.to_string()),
        plus: sign == Some('+'),
        separator: number.separator,
        min_digits,
        decimals: number.fraction.len().min(MAX_COUNTER_DECIMALS),
    })
}

/// Counts decimal places of a number without floating-point tail noise (e.g. `0.1 + 0.2 -> 1`).
///
/// Mirrors `decimalPlaces` in `engine/counterFormat.js`.
pub fn decimal_places(value: f64) -> usize {
    if !value.is_finite() || value == 0.0 {
        return 0;
    }
    // Format to 15 significant digits in scientific notation, then normalize.
    let sci = format!("{:.14e}", value.abs());
    let mut parts = sci.split('e');
    let mantissa = parts.next().unwrap_or("0");
    let exp: i32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let trimmed_mantissa = if let Some((int_p, frac_p)) = mantissa.split_once('.') {
        let frac_trimmed = frac_p.trim_end_matches('0');
        if frac_trimmed.is_empty() {
            int_p.to_string()
        } else {
            format!("{int_p}.{frac_trimmed}")
        }
    } else {
        mantissa.to_string()
    };
    let frac_len = trimmed_mantissa
        .split_once('.')
        .map_or(0i32, |(_, f)| f.len() as i32);
    let decimals = frac_len - exp;
    decimals.clamp(0, MAX_COUNTER_DECIMALS as i32) as usize
}

fn group_digits(digits: &str, sep: &str) -> String {
    if digits.len() <= 3 || sep.is_empty() {
        return digits.to_string();
    }
    let bytes = digits.as_bytes();
    let mut groups = Vec::new();
    let mut end = bytes.len();
    while end > 0 {
        let start = end.saturating_sub(3);
        groups.push(&digits[start..end]);
        end = start;
    }
    groups.reverse();
    groups.join(sep)
}

/// Formats a non-negative finite `f64` to `places` decimal digits (`0..=10`) using
/// exact ECMA-262 `Number.prototype.toFixed` semantics (round half ties away from zero
/// on the exact IEEE-754 dyadic rational value).
fn to_fixed_half_up(abs_val: f64, places: usize) -> String {
    debug_assert!(places <= MAX_COUNTER_DECIMALS);
    if !abs_val.is_finite() || abs_val == 0.0 {
        return if places == 0 {
            "0".to_string()
        } else {
            format!("0.{}", "0".repeat(places))
        };
    }
    // Above 1e20 an f64 has no fractional bits at all, so standard formatting has no tie to round.
    if abs_val >= 1e20 {
        return format!("{:.prec$}", abs_val, prec = places);
    }

    let bits = abs_val.to_bits();
    let exp_bits = ((bits >> 52) & 0x7ff) as i32;
    let frac_bits = bits & ((1u64 << 52) - 1);
    let (m, e): (u128, i32) = if exp_bits == 0 {
        (u128::from(frac_bits), -1074)
    } else {
        (u128::from((1u64 << 52) | frac_bits), exp_bits - 1023 - 52)
    };

    let p5 = 5u128.pow(places as u32);
    let val = m * p5;
    let shift = e + (places as i32);

    let scaled: u128 = if shift >= 0 {
        val << (shift as u32)
    } else {
        let r = (-shift) as u32;
        if r > 127 {
            0
        } else {
            let mut quot = val >> r;
            let rem = val & ((1u128 << r) - 1);
            let half = 1u128 << (r - 1);
            if rem >= half {
                quot += 1;
            }
            quot
        }
    };

    if places == 0 {
        scaled.to_string()
    } else {
        let digits = scaled.to_string();
        if digits.len() <= places {
            format!("0.{}{digits}", "0".repeat(places - digits.len()))
        } else {
            let split = digits.len() - places;
            format!("{}.{}", &digits[..split], &digits[split..])
        }
    }
}

/// Formats `value` using `format` and `decimals` (defaulting to `format.decimals`).
///
/// Mirrors `formatCounterValue` in `engine/counterFormat.js`.
pub fn format_counter_value(
    format: &CounterFormat,
    value: f64,
    decimals: Option<usize>,
) -> String {
    let places = decimals
        .unwrap_or(format.decimals)
        .min(MAX_COUNTER_DECIMALS);
    let number = if value.is_finite() { value } else { 0.0 };
    let fixed = to_fixed_half_up(number.abs(), places);
    let (whole_raw, frac) = fixed.split_once('.').unwrap_or((fixed.as_str(), ""));
    let is_zero = !fixed.bytes().any(|b| (b'1'..=b'9').contains(&b));

    let mut whole = if format.min_digits == 0 && whole_raw == "0" && places > 0 {
        String::new()
    } else {
        whole_raw.to_string()
    };
    if whole.len() < format.min_digits {
        let pad = format.min_digits - whole.len();
        whole = format!("{}{whole}", "0".repeat(pad));
    }
    if !format.separator.is_empty() && !(format.separator == "." && places > 0) {
        whole = group_digits(&whole, &format.separator);
    }

    let sign = if is_zero {
        ""
    } else if number < 0.0 {
        format.minus.as_str()
    } else if format.plus {
        "+"
    } else {
        ""
    };

    let sign_at = format.sign_at.min(format.prefix.len());
    let prefix = format!(
        "{}{}{}",
        &format.prefix[..sign_at],
        sign,
        &format.prefix[sign_at..]
    );
    if places > 0 {
        format!("{prefix}{whole}.{frac}{}", format.suffix)
    } else {
        format!("{prefix}{whole}{}", format.suffix)
    }
}

// ---------------------------------------------------------------------------
// Counter stepping & validation (engine/counter.js)
// ---------------------------------------------------------------------------

/// Core parameters of a Counter animation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CounterSpec {
    pub id: String,
    pub start: f64,
    pub duration: f64,
    #[serde(default)]
    pub easing: Easing,
    #[serde(default = "default_intensity")]
    pub intensity: u8,
    pub from: f64,
    pub to: f64,
    pub step: f64,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_intensity() -> u8 {
    50
}

fn default_enabled() -> bool {
    true
}

/// Precomputed step count and direction for a `CounterSpec`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CounterSteps {
    pub from: f64,
    pub to: f64,
    pub step: f64,
    pub direction: f64,
    pub ratio: f64,
    pub count: u64,
}

/// Validates counter numeric bounds (`counterValueProblem`). Returns `None` if valid.
pub fn counter_value_problem(from: f64, to: f64, step: f64) -> Option<String> {
    for (name, val) in [("From", from), ("To", to)] {
        if !val.is_finite() {
            return Some(format!("A Counter's {name} must be a number."));
        }
        if val.abs() > MAX_COUNTER_VALUE {
            return Some(format!(
                "A Counter's {name} must be from -{MAX_COUNTER_VALUE} to {MAX_COUNTER_VALUE}."
            ));
        }
    }
    if !step.is_finite() {
        return Some("A Counter's Step must be a number.".to_string());
    }
    if step < MIN_COUNTER_STEP {
        return Some(format!(
            "A Counter's Step must be at least {MIN_COUNTER_STEP}; it counts toward To, so it is never negative."
        ));
    }
    if step > MAX_COUNTER_VALUE {
        return Some(format!(
            "A Counter's Step must be at most {MAX_COUNTER_VALUE}."
        ));
    }
    if (to - from).abs() / step > MAX_COUNTER_STEPS {
        return Some(format!(
            "A Counter can take at most {MAX_COUNTER_STEPS} steps; use a larger Step."
        ));
    }
    None
}

/// Returns an error message if `text` has no digits (`counterTextProblem`).
pub fn counter_text_problem(text: &str) -> Option<String> {
    if parse_counter_text(text).is_some() {
        None
    } else {
        Some(format!(
            "A Counter needs a number in the text, such as 0, 42%, or $1,234.50; \"{text}\" has no digits."
        ))
    }
}

/// Computes `CounterSteps` (`counterSteps` in `engine/counter.js`).
pub fn counter_steps(from: f64, to: f64, step: f64) -> CounterSteps {
    let f = if from.is_finite() { from } else { 0.0 };
    let t = if to.is_finite() { to } else { 0.0 };
    let s = if step.is_finite() {
        step.max(MIN_COUNTER_STEP)
    } else {
        1.0
    };
    let ratio = (t - f).abs() / s;
    let count = if ratio == 0.0 {
        0
    } else {
        ((ratio - STEP_TOLERANCE).ceil().max(1.0)) as u64
    };
    CounterSteps {
        from: f,
        to: t,
        step: s,
        direction: if t >= f { 1.0 } else { -1.0 },
        ratio,
        count,
    }
}

/// Step index at eased `progress` in `[0, 1]` (`counterIndexAt`).
pub fn counter_index_at(progress: f64, steps: CounterSteps) -> u64 {
    let amount = if progress.is_finite() {
        progress.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let raw = (amount * steps.ratio + STEP_TOLERANCE).floor().max(0.0) as u64;
    raw.min(steps.count)
}

/// Numeric value after `index` steps (`counterValueAt`). Lands exactly on `to` at `steps.count`.
pub fn counter_value_at(index: u64, steps: CounterSteps) -> f64 {
    if index >= steps.count {
        return steps.to;
    }
    if index == 0 {
        return steps.from;
    }
    steps.from + steps.direction * (index as f64) * steps.step
}

/// Resolves the `CounterFormat` for `layer_text` and a `CounterSpec` (`counterFormatOf`).
pub fn counter_format_of(layer_text: &str, counter: &CounterSpec) -> CounterFormat {
    let mut format = parse_counter_text(layer_text).unwrap_or_else(|| plain_counter_format(0));
    let decimals = format
        .decimals
        .max(decimal_places(counter.from))
        .max(decimal_places(counter.to))
        .max(decimal_places(counter.step))
        .min(MAX_COUNTER_DECIMALS);
    format.decimals = decimals;
    format
}

/// Formatted counter text at `index` steps (`counterTextAt`).
pub fn counter_text_at(format: &CounterFormat, index: u64, steps: CounterSteps) -> String {
    format_counter_value(format, counter_value_at(index, steps), Some(format.decimals))
}

// ---------------------------------------------------------------------------
// Counter easing pieces & timing solver (engine/counterSchedule.js)
// ---------------------------------------------------------------------------

fn clamped_easing(easing: &Easing, progress: f64, intensity: u8) -> f64 {
    easing_at(easing, progress, intensity).clamp(0.0, 1.0)
}

fn turning_point(easing: &Easing, low: f64, high: f64, highest: bool, intensity: u8) -> f64 {
    let ratio = (5.0f64.sqrt() - 1.0) / 2.0;
    let score = |p: f64| {
        let sign = if highest { 1.0 } else { -1.0 };
        sign * clamped_easing(easing, p, intensity)
    };
    let mut a = low;
    let mut b = high;
    for _ in 0..SEARCH_STEPS {
        let left = b - ratio * (b - a);
        let right = a + ratio * (b - a);
        if score(left) < score(right) {
            a = left;
        } else {
            b = right;
        }
    }
    (a + b) / 2.0
}

/// Splits `[0.0, 1.0]` into monotone pieces for `easing` (`easingPieces` in `counterSchedule.js`).
///
/// Uses exact analytical breakpoints for `Bounce`, `[0.0, 1.0]` for rising easings, and
/// 1024-sample + golden-section search for oscillating easings (`Elastic`, `Swing`, etc.).
pub fn easing_pieces(easing: &Easing, intensity: u8) -> Vec<f64> {
    if easing.is_monotone_rising() {
        return vec![0.0, 1.0];
    }
    if let Some(exact) = easing_breakpoints(easing, intensity) {
        return exact;
    }
    let mut points = vec![0.0];
    let mut direction = 0i8;
    let mut previous = clamped_easing(easing, 0.0, intensity);
    for idx in 1..=TURN_SAMPLES {
        let p = (idx as f64) / (TURN_SAMPLES as f64);
        let value = clamped_easing(easing, p, intensity);
        let change = value - previous;
        previous = value;
        let now = if change > 1e-12 {
            1
        } else if change < -1e-12 {
            -1
        } else {
            0
        };
        if now == 0 {
            continue;
        }
        if direction != 0 && now != direction {
            let low = ((idx as f64) - 2.0).max(0.0) / (TURN_SAMPLES as f64);
            let turn = turning_point(easing, low, p, direction > 0, intensity);
            if turn > *points.last().unwrap_or(&0.0) {
                points.push(turn);
            }
        }
        direction = now;
    }
    points.push(1.0);
    points
}

fn piece_of(pieces: &[f64], progress: f64) -> usize {
    let mut idx = 0usize;
    while idx + 2 < pieces.len() && pieces[idx + 1] <= progress {
        idx += 1;
    }
    idx
}

/// Instantaneous Counter state at time `t` (`counterStateAt` in `counterSchedule.js`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CounterState {
    /// Current step index (`0..=steps.count`).
    pub index: u64,
    /// Time in seconds when `index` first appeared.
    pub since: f64,
    /// Previous step index before this transition (`None` if shown since `counter.start`).
    pub previous: Option<u64>,
    /// Time in seconds when the next step occurs (`f64::INFINITY` if this one stays).
    pub next: f64,
}

/// Computes the active step index, transition time `since`, `previous` step, and `next` step time
/// at `time` seconds on the layer's clock (`counterStateAt`).
pub fn counter_state_at(counter: &CounterSpec, time: f64) -> CounterState {
    let steps = counter_steps(counter.from, counter.to, counter.step);
    let start = if counter.start.is_finite() {
        counter.start
    } else {
        0.0
    };
    let duration = if counter.duration.is_finite() {
        counter.duration.max(SHORTEST_DURATION)
    } else {
        SHORTEST_DURATION
    };
    let pieces = easing_pieces(&counter.easing, counter.intensity);
    let steps_at = |progress: f64| -> u64 {
        counter_index_at(clamped_easing(&counter.easing, progress, counter.intensity), steps)
    };
    let seconds = |progress: f64| -> f64 { start + progress * duration };
    let progress = (time - start) / duration;

    let appeared = |end: f64, index: u64| -> (f64, Option<u64>) {
        let mut piece = piece_of(&pieces, end);
        let mut upper = end;
        loop {
            let lower = pieces[piece];
            if steps_at(lower) == index {
                if piece == 0 {
                    return (start, None);
                }
                upper = lower;
                piece -= 1;
                continue;
            }
            let mut before = lower;
            let mut after = upper;
            for _ in 0..SEARCH_STEPS {
                let mid = (before + after) / 2.0;
                if steps_at(mid) == index {
                    after = mid;
                } else {
                    before = mid;
                }
            }
            return (seconds(after), Some(steps_at(before)));
        }
    };

    if progress >= 1.0 {
        let reached = steps_at(1.0);
        let (since, previous) = if reached == steps.count {
            appeared(1.0, steps.count)
        } else {
            (seconds(1.0), Some(reached))
        };
        return CounterState {
            index: steps.count,
            since,
            previous,
            next: f64::INFINITY,
        };
    }

    let at = progress.max(0.0);
    let index = steps_at(at);
    let (since, previous) = appeared(at, index);

    let mut piece = piece_of(&pieces, at);
    let mut lower = at;
    loop {
        let upper = pieces[piece + 1];
        if steps_at(upper) == index {
            if upper >= 1.0 {
                let next = if index == steps.count {
                    f64::INFINITY
                } else {
                    seconds(1.0)
                };
                return CounterState {
                    index,
                    since,
                    previous,
                    next,
                };
            }
            lower = upper;
            piece += 1;
            continue;
        }
        let mut before = lower;
        let mut after = upper;
        for _ in 0..SEARCH_STEPS {
            let mid = (before + after) / 2.0;
            if steps_at(mid) == index {
                before = mid;
            } else {
                after = mid;
            }
        }
        return CounterState {
            index,
            since,
            previous,
            next: seconds(after),
        };
    }
}
