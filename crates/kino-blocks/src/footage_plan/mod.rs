//! The plan of a whole edit from footage (compose {footage}), ported one to one from
//! `engine/footage/plan.js` and the modules it reads: `cuts.js`, `moments.js`, `pace.js`,
//! `lines.js`, `cards.js`, `treatments.js`, the shot layout and `frameShot` of `layout.js`,
//! `burned.js` (crop, ways out, burned text, subtitle ranges), `faceParts.js`, `cueShows.js`
//! and `refPace.js`;
//! and the edit ops that build the plan (`ops.js`, [`footage_ops`]).
//!
//! Plain data in, plain data out: [`plan_edit`] takes the same measured-clip JSON the original
//! reads and answers the same plan, key for key and number for number (the parity test in
//! `crates/kino-parity/tests/footage_plan_parity.rs` runs both). The older `footage.rs` is a
//! loose port its current callers still use; this module does not replace it yet.

// `!(x > 0.0)` is the original's own test and is true for NaN, which `x <= 0.0` is not.
#![allow(clippy::neg_cmp_op_on_partial_ord)]

pub mod burned;
pub mod burned_text;
pub mod cards;
pub mod cue_shows;
pub mod cuts;
pub mod face_parts;
pub mod input;
pub mod json;
pub mod layout;
pub mod lines;
pub mod moments;
pub mod ops;
pub mod pace;
pub mod plan;
pub mod ref_pace;
pub mod treatments;

pub use ops::{footage_cues, footage_ops, suffix_footage_ops};
pub use plan::{plan_edit, plan_edit_with_card_lines};
pub use treatments::{
    EXPANDED_ACCENTS, EXPANDED_TYPE_PAIRS, PaletteSpec, edit_style_with_grammar,
    footage_brand_with_direction, palette_for_world, resolve_palette,
};

use std::cmp::Ordering;

pub(crate) use crate::scene::values::{round, round_to, whole};

/// JS `Math.max(a, b)`: NaN when either is NaN.
pub(crate) fn jmax(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.max(b)
    }
}

/// JS `Math.min(a, b)`: NaN when either is NaN.
pub(crate) fn jmin(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.min(b)
    }
}

/// JS `Math.max(...list)` (`-Infinity` for none).
pub(crate) fn max_of(list: impl IntoIterator<Item = f64>) -> f64 {
    list.into_iter().fold(f64::NEG_INFINITY, jmax)
}

/// JS `Math.min(...list)` (`Infinity` for none).
pub(crate) fn min_of(list: impl IntoIterator<Item = f64>) -> f64 {
    list.into_iter().fold(f64::INFINITY, jmin)
}

/// The order a JS sort comparator's number means (NaN as equal).
pub(crate) fn order(diff: f64) -> Ordering {
    if diff < 0.0 {
        Ordering::Less
    } else if diff > 0.0 {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

/// A number as JS writes it in a string (`3`, `0.25`, `-1.5`, `Infinity`).
pub fn js_num(value: f64) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if value == 0.0 {
        return "0".into();
    }
    let size = value.abs();
    if !(1e-6..1e21).contains(&size) {
        let text = format!("{value:e}");
        return match text.split_once('e') {
            Some((mantissa, exponent)) if !exponent.starts_with('-') => {
                format!("{mantissa}e+{exponent}")
            }
            _ => text,
        };
    }
    format!("{value}")
}

/// JS `String(text).slice(0, most)` in UTF-16 units.
pub(crate) fn slice16(text: &str, most: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().take(most).collect();
    String::from_utf16_lossy(&units)
}

/// The length of a text in UTF-16 units, as JS counts it.
pub(crate) fn len16(text: &str) -> usize {
    text.encode_utf16().count()
}
