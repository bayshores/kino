//! The receipt's line for a text that breaks where nobody wrote a break: a word cut in two by its
//! box, or a few words meant as one line that take more. It names the size that fits.

use std::collections::HashMap;

use kino_ops::schema_to_text_input;
use kino_schema::{Document, Layer, LayerType};
use kino_text::{FontRegistry, ShapedText, TextResize, layout_text};

/// A text of up to this many characters and words is read as one line; a longer one wraps on
/// purpose.
const SHORT_CHARACTERS: usize = 24;
const SHORT_WORDS: usize = 4;
/// The most texts one receipt names.
const MOST: usize = 3;

/// What decides where a text breaks.
fn wrap_key(layer: &Layer) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}|{:?}|{:?}|{:?}",
        layer.text,
        layer.width,
        layer.font_size,
        layer.font_family,
        layer.font_weight,
        layer.letter_spacing,
        layer.text_resize,
        layer.text_case,
        layer.font_style
    )
}

/// The texts of `after` the edit made, or gave new words, a new box or new type.
fn changed<'a>(before: &Document, after: &'a Document) -> Vec<&'a Layer> {
    let texts = |doc: &'a Document| {
        (doc.scenes.iter().flat_map(|scene| &scene.layers))
            .filter(|layer| layer.layer_type == LayerType::Text && layer.text_path.is_none())
    };
    let known: HashMap<&str, String> = (before.scenes.iter().flat_map(|scene| &scene.layers))
        .filter(|layer| layer.layer_type == LayerType::Text)
        .map(|layer| (layer.id.as_str(), wrap_key(layer)))
        .collect();
    texts(after)
        .filter(|layer| {
            !layer.text.trim().is_empty() && known.get(layer.id.as_str()) != Some(&wrap_key(layer))
        })
        .collect()
}

/// The word cut in two at a line's end, as the pieces it is drawn in.
fn broken_word(shaped: &ShapedText) -> Option<(String, String)> {
    let units: Vec<u16> = shaped.text.encode_utf16().collect();
    shaped.lines.windows(2).find_map(|pair| {
        let before = pair[1].utf16_start.checked_sub(1)?;
        let last = char::from_u32(u32::from(*units.get(before)?))?;
        let first = pair[1].text.chars().next()?;
        // Chinese and Japanese break between any two characters; a hyphen is a place to break.
        let whole = |c: char| (c.is_alphanumeric() || ":.,'%$".contains(c)) && (c as u32) < 0x2e80;
        (whole(last) && whole(first)).then(|| {
            let head = pair[0].text.split_whitespace().last().unwrap_or_default();
            let tail = pair[1].text.split_whitespace().next().unwrap_or_default();
            (head.to_owned(), tail.to_owned())
        })
    })
}

/// The width `text` takes in the layer's type with no box around it.
fn free_width(layer: &Layer, text: String, fonts: &FontRegistry) -> Option<f64> {
    let mut input = schema_to_text_input(layer);
    input.text = text;
    input.text_resize = TextResize::WidthHeight;
    input.text_style_ranges = Vec::new();
    Some(layout_text(&input, fonts).ok()?.natural_width)
}

/// The largest whole size at which `text` fits the layer's box, or None when it takes none.
fn size_that_fits(layer: &Layer, text: &str, fonts: &FontRegistry) -> Option<f64> {
    let wide = free_width(layer, text.to_owned(), fonts)?;
    let mut size = (layer.font_size * layer.width / wide).floor();
    // Type set by optical size does not scale exactly, so the answer is measured.
    for _ in 0..4 {
        let mut smaller = layer.clone();
        smaller.font_size = size;
        if size < 1.0 || free_width(&smaller, text.to_owned(), fonts)? <= layer.width {
            break;
        }
        size -= 1.0;
    }
    (size >= 1.0).then_some(size)
}

fn note(layer: &Layer, fonts: &FontRegistry) -> Option<String> {
    let shaped = layout_text(&schema_to_text_input(layer), fonts).ok()?;
    let written = layer.text.split('\n').count();
    if shaped.lines.len() <= written {
        return None;
    }
    let short = layer.text.trim().chars().count() <= SHORT_CHARACTERS
        && layer.text.split_whitespace().count() <= SHORT_WORDS
        && written == 1;
    let broken = broken_word(&shaped);
    if broken.is_none() && !short {
        return None;
    }
    // A short text fits as it is written; in a longer one it is the widest word that must fit.
    let (fitting, what) = if short {
        (layer.text.trim().to_owned(), "it on one line")
    } else {
        let words: Vec<&str> = layer.text.split_whitespace().collect();
        (words.join("\n"), "every word whole")
    };
    let says = match broken {
        Some((head, tail)) => format!("breaks a word: \"{head}\" / \"{tail}\""),
        None => {
            let lines: Vec<String> = (shaped.lines.iter())
                .map(|line| format!("\"{}\"", line.text.trim()))
                .collect();
            format!("wraps to {} lines: {}", lines.len(), lines.join(" / "))
        }
    };
    let fits = size_that_fits(layer, &fitting, fonts)
        .map(|size| format!("; fontSize {size} keeps {what}"))
        .unwrap_or_default();
    Some(format!(
        "{} (fontSize {}, {} px wide) {says}{fits}",
        layer.name,
        layer.font_size,
        layer.width.round()
    ))
}

/// One line for each text the edit changed that breaks where nobody wrote a break, at most three.
/// `fonts` is asked for only when a text changed.
pub(crate) fn notes(
    before: &Document,
    after: &Document,
    fonts: impl FnOnce() -> FontRegistry,
) -> Vec<String> {
    let texts = changed(before, after);
    if texts.is_empty() {
        return Vec::new();
    }
    let fonts = fonts();
    let mut said: Vec<String> = texts.iter().filter_map(|text| note(text, &fonts)).collect();
    if said.len() > MOST {
        let more = said.len() - MOST;
        said.truncate(MOST);
        said.push(format!("{more} more texts break the same way"));
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_its_box_breaks_is_named_with_the_size_that_fits() {
        let fonts = FontRegistry::with_bundled;
        let empty = kino_schema::create_document();
        let with = |text: &str, size: f64, width: f64| {
            let mut doc = empty.clone();
            let mut layer = kino_schema::create_layer_with_id(LayerType::Text, "word");
            layer.text = text.to_owned();
            layer.font_size = size;
            layer.width = width;
            doc.scenes[0].layers.push(layer);
            doc
        };
        let said = |doc: &Document| notes(&empty, doc, fonts);

        let broken = said(&with("LAMP", 700.0, 1620.0));
        assert_eq!(broken.len(), 1, "{broken:?}");
        assert!(
            broken[0].contains("breaks a word: \"LAM\" / \"P\""),
            "{broken:?}"
        );
        let size: f64 = (broken[0].split("; fontSize ").nth(1).unwrap())
            .split(' ')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        // The size it names does fit, and one that fits says nothing.
        assert!(said(&with("LAMP", size, 1620.0)).is_empty());
        assert!(!said(&with("LAMP", size + 2.0, 1620.0)).is_empty());

        // Two words meant as one line; a sentence wraps on purpose; an unchanged text is not said.
        let two = said(&with("Good night", 300.0, 1200.0));
        assert!(
            two[0].contains("wraps to 2 lines: \"Good\" / \"night\""),
            "{two:?}"
        );
        let sentence = "The lamp goes out when the last person has left the room";
        assert!(said(&with(sentence, 100.0, 900.0)).is_empty());
        let same = with("LAMP", 700.0, 1620.0);
        assert!(notes(&same, &same, fonts).is_empty());
    }
}
