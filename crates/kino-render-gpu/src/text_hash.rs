//! What a text layer's kept picture depends on, without writing its outlines out as JSON: that took
//! longer than drawing the frame. Every struct is taken apart whole, so a new field cannot be missed.

use std::hash::{Hash, Hasher};

use kino_anim::render_tree::RenderTextData;
use kino_text::{CubicSegment, GlyphOutline, OutlineContour, ShapedGlyph, ShapedLine, ShapedText};
use kino_text::{TextBox, utf16::GraphemeSpan};
use serde::Serialize;

/// Hashes anything serde can write, for the parts that are small.
pub(crate) fn hash_json(value: &impl Serialize, h: &mut impl Hasher) {
    if let Ok(text) = serde_json::to_string(value) {
        text.hash(h);
    }
}

fn numbers(values: &[f64], h: &mut impl Hasher) {
    values.iter().for_each(|v| v.to_bits().hash(h));
}

fn hash_box(b: &TextBox, h: &mut impl Hasher) {
    numbers(&[b.x, b.y, b.width, b.height], h);
}

pub(crate) fn hash_text(data: &RenderTextData, h: &mut impl Hasher) {
    let RenderTextData {
        text,
        font_family,
        font_source,
        font_size,
        font_weight,
        line_height,
        letter_spacing,
        style_ranges,
        shaped,
        layout_input,
        units,
        text_path,
    } = data;
    (text, font_family, font_source).hash(h);
    numbers(
        &[*font_size, *font_weight, *line_height, *letter_spacing],
        h,
    );
    hash_json(&(style_ranges, layout_input, units, text_path), h);
    shaped.is_some().hash(h);
    if let Some(shaped) = shaped {
        hash_shaped(shaped, h);
    }
}

fn hash_shaped(shaped: &ShapedText, h: &mut impl Hasher) {
    let ShapedText {
        text,
        width,
        height,
        natural_width,
        natural_height,
        font_size,
        line_height,
        lines,
    } = shaped;
    (text, lines.len()).hash(h);
    let sizes = [*width, *height, *natural_width, *natural_height];
    numbers(&sizes, h);
    numbers(&[*font_size, *line_height], h);
    for line in lines {
        let ShapedLine {
            text,
            utf16_start,
            utf16_end,
            x,
            y,
            width,
            ascent,
            descent,
            line_height,
            font_size,
            direction,
            has_fallback,
            graphemes,
            glyphs,
        } = line;
        (text, utf16_start, utf16_end, direction, has_fallback).hash(h);
        numbers(&[*x, *y, *width, *ascent, *descent], h);
        numbers(&[*line_height, *font_size], h);
        graphemes.len().hash(h);
        for GraphemeSpan {
            text,
            byte_start,
            byte_end,
            utf16_start,
            utf16_end,
        } in graphemes
        {
            (text, byte_start, byte_end, utf16_start, utf16_end).hash(h);
        }
        glyphs.len().hash(h);
        glyphs.iter().for_each(|glyph| hash_glyph(glyph, h));
    }
}

fn hash_glyph(glyph: &ShapedGlyph, h: &mut impl Hasher) {
    let ShapedGlyph {
        glyph_id,
        face_id,
        utf16_start,
        utf16_end,
        cluster,
        direction,
        level,
        hidden,
        missing,
        x,
        y,
        advance,
        scale,
        rotation,
        shift,
        stretch_x,
        stretch_y,
        fill,
        bounds,
        outline,
        color,
    } = glyph;
    (glyph_id, face_id, utf16_start, utf16_end, cluster).hash(h);
    (direction, level, hidden, missing, fill).hash(h);
    numbers(&[*x, *y, *advance, *scale, *rotation, *shift], h);
    numbers(&[*stretch_x, *stretch_y], h);
    hash_box(bounds, h);
    // The path text says the same as the contours.
    let GlyphOutline {
        svg_path: _,
        contours,
        ink_box,
    } = outline;
    ink_box.is_some().hash(h);
    if let Some(ink) = ink_box {
        hash_box(ink, h);
    }
    contours.len().hash(h);
    for contour in contours {
        let OutlineContour {
            start,
            segments,
            closed,
        } = contour;
        (closed, segments.len()).hash(h);
        numbers(start, h);
        for CubicSegment { c1, c2, end } in segments {
            numbers(c1, h);
            numbers(c2, h);
            numbers(end, h);
        }
    }
    color.is_some().hash(h);
    if color.is_some() {
        hash_json(color, h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::hash::DefaultHasher;

    #[test]
    fn a_text_picture_is_kept_until_an_outline_or_a_setting_changes() {
        let input = kino_text::TextLayoutInput {
            text: "Ag".to_string(),
            ..serde_json::from_str(r#"{"text":""}"#).unwrap()
        };
        let fonts = kino_text::FontRegistry::with_bundled();
        let shaped = kino_text::layout_text(&input, &fonts).unwrap();
        let data = RenderTextData {
            text: input.text.clone(),
            font_family: "Inter".to_string(),
            font_source: String::new(),
            font_size: 48.0,
            font_weight: 400.0,
            line_height: 1.0,
            letter_spacing: 0.0,
            style_ranges: Vec::new(),
            shaped: Some(shaped),
            layout_input: Some(input),
            units: Vec::new(),
            text_path: None,
        };
        let key = |data: &RenderTextData| {
            let mut h = DefaultHasher::new();
            hash_text(data, &mut h);
            h.finish()
        };
        assert_eq!(key(&data), key(&data.clone()));
        let mut moved = data.clone();
        moved.shaped.as_mut().unwrap().lines[0].glyphs[1]
            .outline
            .contours[0]
            .segments[0]
            .c1[0] += 1e-6;
        let mut spaced = data.clone();
        spaced.letter_spacing = 0.5;
        let mut keys = vec![key(&data), key(&moved), key(&spaced)];
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), 3);
    }
}
