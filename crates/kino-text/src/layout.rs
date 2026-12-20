//! Real GSUB/GPOS text shaping (`rustybuzz`), line wrapping, alignment,
//! intrinsic resizing, and per-character / per-word / per-line unit boxes.
//!
//! Ported 1:1 from `engine/textLayout.js` and `engine/textUnitGeometry.js`.

use std::num::NonZeroUsize;

use lru::LruCache;
use rustybuzz::ttf_parser::Tag as RbTag;
use rustybuzz::{Direction as RbDirection, Face as RbFace, Feature as RbFeature, UnicodeBuffer};
use skrifa::MetadataProvider;
use skrifa::instance::LocationRef;

use crate::bidi::{
    BidiContext, DisplayStyleRun, EffectiveSpanStyle, ItemizedRun, TextDirection, itemize_text,
};
use crate::color_font::{ColorGlyphData, ColorGlyphMetrics};
use crate::metrics::{
    layout_font_size, letter_jitter_at, letter_spacing_pixels, line_height_pixels,
};
use crate::outline::{extract_glyph_outline_unscaled, missing_glyph_outline};
use crate::registry::{FontRegistry, ResolvedFace, is_formatting_only, is_whitespace_or_ignorable};
use crate::utf16::{
    GraphemeSpan, TextSourceMap, grapheme_spans, nfc_normalize, slice_text_style_ranges,
    utf8_to_utf16_offset, utf16_len,
};
use crate::{
    ShapedGlyph, ShapedLine, ShapedText, TextAlign, TextBox, TextError, TextLayoutInput,
    TextResize, TextUnitBox, TextUnitMode, VerticalAlign,
};

struct ShapedRunInternal {
    utf16_start: usize,
    utf16_end: usize,
    width: f64,
    spacing_clusters: usize,
    glyphs: Vec<ShapedGlyph>,
    ascent: f64,
    descent: f64,
    font_size: f64,
    has_fallback: bool,
    visual_order: usize,
    style: EffectiveSpanStyle,
}

fn rb_feature(tag: &[u8; 4], value: u32) -> RbFeature {
    RbFeature::new(RbTag::from_bytes(tag), value, ..)
}

fn cluster_for_utf16(graphemes: &[GraphemeSpan], utf16_start: usize) -> usize {
    if graphemes.is_empty() {
        return 0;
    }
    let mut low = 0usize;
    let mut high = graphemes.len();
    while low < high {
        let mid = (low + high) / 2;
        if graphemes[mid].utf16_end > utf16_start {
            high = mid;
        } else {
            low = mid + 1;
        }
    }
    low.min(graphemes.len() - 1)
}

#[allow(clippy::too_many_arguments)]
fn missing_run(
    text: &str,
    style: &EffectiveSpanStyle,
    face: &ResolvedFace,
    direction: TextDirection,
    level: u8,
    utf16_start: usize,
    utf16_end: usize,
    visual_order: usize,
) -> ShapedRunInternal {
    let font_size = layout_font_size(style.font_size);
    let scale = font_size / 1000.0;
    let graphemes = grapheme_spans(text);
    let spacing = letter_spacing_pixels(style.letter_spacing, font_size);
    let missing_outline = missing_glyph_outline();

    let mut ordered: Vec<(usize, &GraphemeSpan)> = graphemes.iter().enumerate().collect();
    if direction == TextDirection::Rtl {
        ordered.reverse();
    }

    let mut cursor = 0.0;
    let mut spacing_clusters = 0usize;
    let mut glyphs = Vec::with_capacity(ordered.len());

    for (cluster, part) in ordered {
        let hidden = is_formatting_only(&part.text);
        if !hidden {
            if spacing_clusters > 0 {
                cursor += spacing;
            }
            spacing_clusters += 1;
        }
        let invisible = is_whitespace_or_ignorable(&part.text);
        let advance = if hidden { 0.0 } else { font_size * 0.8 };
        let lift = (style.baseline_shift / 100.0) * font_size;

        glyphs.push(ShapedGlyph {
            glyph_id: 0,
            face_id: face.face.entry.id.clone(),
            utf16_start: part.utf16_start,
            utf16_end: part.utf16_end,
            cluster,
            direction,
            level,
            hidden,
            missing: !invisible,
            x: cursor,
            y: 0.0,
            advance,
            scale,
            rotation: style.rotation,
            shift: lift,
            stretch_x: style.scale_x,
            stretch_y: style.scale_y,
            fill: style.fill.clone(),
            bounds: TextBox {
                x: font_size * 0.1,
                y: -font_size * 0.8,
                width: font_size * 0.6,
                height: font_size * 0.8,
            },
            outline: if invisible {
                crate::outline::GlyphOutline::empty()
            } else {
                missing_outline.clone()
            },
            color: None,
        });
        cursor += advance;
    }

    ShapedRunInternal {
        utf16_start,
        utf16_end,
        width: cursor,
        spacing_clusters,
        glyphs,
        ascent: font_size * 0.8,
        descent: font_size * 0.2,
        font_size,
        has_fallback: true,
        visual_order,
        style: style.clone(),
    }
}

fn shape_face_run(run: &ItemizedRun) -> Result<ShapedRunInternal, TextError> {
    if run.face.missing_glyph {
        return Ok(missing_run(
            &run.text,
            &run.style,
            &run.face,
            run.direction,
            run.level,
            run.utf16_start,
            run.utf16_end,
            run.visual_order,
        ));
    }

    let font_size = layout_font_size(run.style.font_size);
    let upm = f64::from(run.face.face.entry.units_per_em);
    let scale = font_size / upm;
    let spacing = letter_spacing_pixels(run.style.letter_spacing, font_size);
    let lift = (run.style.baseline_shift / 100.0) * font_size;

    let mut rb_face = RbFace::from_slice(run.face.face.bytes.as_slice(), 0)
        .ok_or_else(|| TextError::Font("rustybuzz failed to parse font face".to_string()))?;
    let rb_vars = run.face.rustybuzz_variations();
    if !rb_vars.is_empty() {
        rb_face.set_variations(&rb_vars);
    }

    let mut features = vec![
        rb_feature(b"kern", u32::from(run.style.kerning)),
        rb_feature(b"liga", u32::from(run.style.ligatures)),
        rb_feature(b"clig", u32::from(run.style.ligatures)),
    ];
    if !run.style.ligatures {
        features.push(rb_feature(b"calt", 0));
    }
    if run.style.tabular_numbers {
        features.push(rb_feature(b"tnum", 1));
    }
    if run.mirrored {
        features.push(rb_feature(b"rtlm", 0));
    }

    let mut buffer = UnicodeBuffer::new();
    buffer.push_str(&run.text);
    buffer.set_direction(match run.direction {
        TextDirection::Ltr => RbDirection::LeftToRight,
        TextDirection::Rtl => RbDirection::RightToLeft,
    });

    let output = rustybuzz::shape(&rb_face, &features, buffer);
    let infos = output.glyph_infos();
    let positions = output.glyph_positions();

    let graphemes = grapheme_spans(&run.text);
    let text_u16_len = utf16_len(&run.text);

    // Map each shaped glyph's UTF-8 cluster offset to a UTF-16 [start, end) range.
    let mut byte_starts: Vec<usize> = infos.iter().map(|info| info.cluster as usize).collect();
    let mut sorted_unique_clusters = byte_starts.clone();
    sorted_unique_clusters.sort_unstable();
    sorted_unique_clusters.dedup();

    let skrifa_font = run.face.face.font_ref()?;
    let loc = LocationRef::new(run.face.normalized_coords());
    let has_color_tables = run.face.face.color_tables.has_color_tables();
    let ascent_units = run.face.face.entry.ascent;
    let descent_units = run.face.face.entry.descent;

    let mut items: Vec<(usize, bool, ShapedGlyph)> = Vec::with_capacity(infos.len());

    for (idx, (info, pos)) in infos.iter().zip(positions.iter()).enumerate() {
        let b_start = byte_starts[idx].min(run.text.len());
        let b_end = match sorted_unique_clusters.binary_search(&b_start) {
            Ok(pos_idx) => sorted_unique_clusters
                .get(pos_idx + 1)
                .copied()
                .unwrap_or(run.text.len()),
            Err(_) => run.text.len(),
        }
        .min(run.text.len())
        .max(b_start);

        let u16_start = utf8_to_utf16_offset(&run.text, b_start).min(text_u16_len);
        let u16_end = utf8_to_utf16_offset(&run.text, b_end)
            .min(text_u16_len)
            .max(u16_start);
        let cluster = cluster_for_utf16(&graphemes, u16_start);
        let source_slice = if run.text.is_char_boundary(b_start) && run.text.is_char_boundary(b_end)
        {
            &run.text[b_start..b_end]
        } else {
            ""
        };
        let invisible = source_slice.is_empty() || is_whitespace_or_ignorable(source_slice);
        let hidden = is_formatting_only(source_slice);
        let gid16 = info.glyph_id as u16;

        let mut color: Option<ColorGlyphData> = None;
        let mut outline = crate::outline::GlyphOutline::empty();
        let mut bounds = TextBox::default();
        let mut is_invalid = false;

        if !invisible {
            if has_color_tables {
                let c_metrics = ColorGlyphMetrics {
                    units_per_em: upm,
                    ascent: ascent_units,
                    descent: -descent_units,
                    advance_width: f64::from(pos.x_advance.max(1)),
                };
                color = run
                    .face
                    .face
                    .color_tables
                    .glyph(gid16, font_size, c_metrics);
            }

            if let Some(ref c) = color {
                match c {
                    ColorGlyphData::Unsupported { .. } => {
                        is_invalid = true;
                    }
                    ColorGlyphData::Bitmap {
                        x,
                        y,
                        width,
                        height,
                        ..
                    }
                    | ColorGlyphData::Svg {
                        x,
                        y,
                        width,
                        height,
                        ..
                    } => {
                        bounds = TextBox {
                            x: x * scale,
                            y: y * scale,
                            width: width * scale,
                            height: height * scale,
                        };
                    }
                    ColorGlyphData::Layers { layers } => {
                        let mut left = f64::INFINITY;
                        let mut top = f64::INFINITY;
                        let mut right = f64::NEG_INFINITY;
                        let mut bottom = f64::NEG_INFINITY;
                        for l in layers {
                            if let Ok(lo) =
                                extract_glyph_outline_unscaled(&skrifa_font, l.glyph_id, loc)
                                && let Some(b) = lo.ink_box
                            {
                                left = left.min(b.x);
                                right = right.max(b.x + b.width);
                                top = top.min(-(b.y + b.height));
                                bottom = bottom.max(-b.y);
                            }
                        }
                        if left.is_finite() {
                            bounds = TextBox {
                                x: left * scale,
                                y: top * scale,
                                width: (right - left).max(0.0) * scale,
                                height: (bottom - top).max(0.0) * scale,
                            };
                        }
                    }
                }
            } else {
                outline = extract_glyph_outline_unscaled(&skrifa_font, gid16, loc)
                    .unwrap_or_else(|_| crate::outline::GlyphOutline::empty());
                if gid16 == 0 || outline.is_empty() {
                    // Check if it's a spacer glyph substituted for a ligature (non-zero gid differing from cmap).
                    let is_spacer = gid16 != 0
                        && source_slice.chars().count() == 1
                        && source_slice.chars().next().is_some_and(|ch| {
                            skrifa_font
                                .charmap()
                                .map(ch)
                                .is_none_or(|mapped| mapped.to_u32() as u16 != gid16)
                        });
                    if !is_spacer {
                        is_invalid = true;
                    }
                } else if let Some(ink) = outline.ink_box {
                    // Font units are Y-up; canvas glyph bounds are Y-down relative to baseline.
                    bounds = TextBox {
                        x: ink.x * scale,
                        y: -(ink.y + ink.height) * scale,
                        width: ink.width * scale,
                        height: ink.height * scale,
                    };
                }
            }
        }

        let synthetic_wdth = if !run.face.face.entry.variable_axes.contains_key("wdth")
            && let Some(&wdth) = run.style.font.axes.get("wdth")
            && wdth.is_finite()
            && (wdth - 100.0).abs() > 0.5
        {
            (wdth / 100.0).clamp(0.25, 2.0)
        } else {
            1.0
        };

        let glyph = ShapedGlyph {
            glyph_id: gid16,
            face_id: run.face.face.entry.id.clone(),
            utf16_start: u16_start,
            utf16_end: u16_end,
            cluster,
            direction: run.direction,
            level: run.level,
            hidden,
            missing: false,
            x: f64::from(pos.x_offset) * scale * synthetic_wdth,
            y: -f64::from(pos.y_offset) * scale,
            advance: if hidden {
                0.0
            } else {
                f64::from(pos.x_advance) * scale * synthetic_wdth
            },
            scale,
            rotation: run.style.rotation,
            shift: lift,
            stretch_x: run.style.scale_x * synthetic_wdth,
            stretch_y: run.style.scale_y,
            fill: run.style.fill.clone(),
            bounds,
            outline,
            color,
        };
        items.push((cluster, is_invalid, glyph));
    }

    // Clear unused mutable warning on byte_starts by keeping it clean.
    let _ = &mut byte_starts;

    // Group contiguous glyphs by cluster, inserting letter spacing between visible clusters
    // and substituting replacement boxes for any invalid cluster.
    let mut glyphs = Vec::with_capacity(items.len());
    let mut cursor = 0.0;
    let mut spacing_clusters = 0usize;
    let mut i = 0usize;
    while i < items.len() {
        let start = i;
        let cluster = items[i].0;
        let mut cluster_hidden = true;
        let mut cluster_invalid = false;
        while i < items.len() && items[i].0 == cluster {
            cluster_hidden &= items[i].2.hidden;
            cluster_invalid |= items[i].1;
            i += 1;
        }
        if !cluster_hidden {
            if spacing_clusters > 0 {
                cursor += spacing;
            }
            spacing_clusters += 1;
        }
        if cluster_invalid {
            if let Some(part) = graphemes.get(cluster) {
                let mut repl = missing_run(
                    &part.text,
                    &run.style,
                    &run.face,
                    run.direction,
                    run.level,
                    part.utf16_start,
                    part.utf16_end,
                    run.visual_order,
                );
                if let Some(mut g) = repl.glyphs.pop() {
                    g.utf16_start = part.utf16_start;
                    g.utf16_end = part.utf16_end;
                    g.cluster = cluster;
                    g.x = cursor;
                    cursor += g.advance;
                    glyphs.push(g);
                }
            }
        } else {
            for item in &items[start..i] {
                let mut g = item.2.clone();
                g.x += cursor;
                cursor += g.advance;
                glyphs.push(g);
            }
        }
    }

    let has_fallback =
        run.face.fallback_for.is_some() || glyphs.iter().any(|g| g.color.is_some() || g.missing);

    Ok(ShapedRunInternal {
        utf16_start: run.utf16_start,
        utf16_end: run.utf16_end,
        width: cursor,
        spacing_clusters,
        glyphs,
        ascent: ascent_units * scale,
        descent: descent_units * scale,
        font_size,
        has_fallback,
        visual_order: run.visual_order,
        style: run.style.clone(),
    })
}

fn shape_line_runs(
    line_text: &str,
    line_byte_start: usize,
    line_utf16_start: usize,
    base_style: &EffectiveSpanStyle,
    style_runs: &[DisplayStyleRun],
    fonts: &FontRegistry,
    bidi: &BidiContext,
) -> Result<ShapedLine, TextError> {
    let runs = itemize_text(
        line_text,
        line_byte_start,
        line_utf16_start,
        base_style,
        style_runs,
        fonts,
        bidi,
    )?;

    let graphemes = grapheme_spans(line_text);
    let base_direction = runs
        .first()
        .map_or(TextDirection::Ltr, |r| r.base_direction);

    let mut shaped_runs: Vec<ShapedRunInternal> = Vec::with_capacity(runs.len());
    for run in &runs {
        shaped_runs.push(shape_face_run(run)?);
    }

    shaped_runs.sort_by(|a, b| {
        a.visual_order
            .cmp(&b.visual_order)
            .then_with(|| a.utf16_start.cmp(&b.utf16_start))
    });

    let mut remaining_spacing = shaped_runs
        .iter()
        .filter(|r| r.spacing_clusters > 0)
        .count();
    let mut cursor = 0.0;
    let mut glyphs = Vec::new();
    let mut max_ascent = 0.0f64;
    let mut max_descent = 0.0f64;
    let mut max_font_size = layout_font_size(base_style.font_size);
    let mut has_fallback = false;

    for (idx, run) in shaped_runs.iter().enumerate() {
        for g in &run.glyphs {
            let mut placed = g.clone();
            placed.x += cursor;
            placed.utf16_start += run.utf16_start;
            placed.utf16_end += run.utf16_start;
            placed.cluster = cluster_for_utf16(&graphemes, placed.utf16_start);
            glyphs.push(placed);
        }
        cursor += run.width;
        if run.spacing_clusters > 0 {
            remaining_spacing = remaining_spacing.saturating_sub(1);
            if remaining_spacing > 0 {
                let next = shaped_runs.get(idx + 1);
                let spacing_style = match next {
                    Some(n) if n.utf16_end == run.utf16_start => &n.style,
                    _ => &run.style,
                };
                cursor +=
                    letter_spacing_pixels(spacing_style.letter_spacing, spacing_style.font_size);
            }
        }
        max_ascent = max_ascent.max(run.ascent);
        max_descent = max_descent.max(run.descent);
        max_font_size = max_font_size.max(run.font_size);
        has_fallback |= run.has_fallback;
    }

    Ok(ShapedLine {
        text: line_text.to_string(),
        utf16_start: line_utf16_start,
        utf16_end: line_utf16_start + utf16_len(line_text),
        x: 0.0,
        y: 0.0,
        width: cursor,
        ascent: max_ascent,
        descent: max_descent,
        line_height: 0.0,
        font_size: max_font_size,
        direction: base_direction,
        has_fallback,
        graphemes,
        glyphs,
    })
}

fn is_break_opportunity(grapheme: &str) -> bool {
    grapheme.chars().any(|ch| {
        let cp = ch as u32;
        ch.is_whitespace()
            || ch == '-'
            || ch == '\u{2010}'
            || ch == '\u{2013}'
            || (0x2e80..=0x9fff).contains(&cp)
    })
}

#[allow(clippy::too_many_arguments)]
fn wrap_paragraph(
    paragraph: &str,
    limit: f64,
    para_byte_start: usize,
    para_utf16_start: usize,
    base_style: &EffectiveSpanStyle,
    style_runs: &[DisplayStyleRun],
    fonts: &FontRegistry,
    bidi: &BidiContext,
) -> Result<Vec<(String, usize, usize)>, TextError> {
    if paragraph.is_empty() {
        return Ok(vec![(String::new(), 0, 0)]);
    }
    if !limit.is_finite() || limit <= 0.0 {
        return Ok(vec![(paragraph.to_string(), 0, 0)]);
    }

    let graphemes = grapheme_spans(paragraph);
    let mut lines = Vec::new();
    let mut start = 0usize;

    let fits = |from_g: usize, end_g: usize| -> Result<bool, TextError> {
        let b0 = graphemes[from_g].byte_start;
        let b1 = graphemes[end_g - 1].byte_end;
        let u0 = graphemes[from_g].utf16_start;
        let shaped = shape_line_runs(
            &paragraph[b0..b1],
            para_byte_start + b0,
            para_utf16_start + u0,
            base_style,
            style_runs,
            fonts,
            bidi,
        )?;
        Ok(shaped.width <= limit + 1e-7)
    };

    while start < graphemes.len() {
        // Exponential gallop + binary search matching `wrapParagraph` in `textLayout.js`.
        let mut fit = start;
        let mut high = start + 1;
        while high <= graphemes.len() && fits(start, high)? {
            fit = high;
            high = if high == graphemes.len() {
                high + 1
            } else {
                graphemes.len().min(start + 2 * (high - start))
            };
        }
        let mut low = fit + 1;
        let mut hi = (high - 1).min(graphemes.len());
        while low <= hi {
            let mid = (low + hi) / 2;
            if fits(start, mid)? {
                fit = mid;
                low = mid + 1;
            } else {
                hi = mid.saturating_sub(1);
                if mid == 0 {
                    break;
                }
            }
        }

        if fit == graphemes.len() {
            let b0 = graphemes[start].byte_start;
            let u0 = graphemes[start].utf16_start;
            lines.push((paragraph[b0..].to_string(), b0, u0));
            break;
        }
        if fit == start {
            fit = start + 1;
        }

        let mut boundary = fit;
        for idx in (start..fit).rev() {
            if is_break_opportunity(&graphemes[idx].text) {
                boundary = idx + 1;
                break;
            }
        }

        let b0 = graphemes[start].byte_start;
        let b1 = graphemes[boundary - 1].byte_end;
        let u0 = graphemes[start].utf16_start;
        let trimmed = paragraph[b0..b1].trim_end_matches([' ', '\t']);
        lines.push((trimmed.to_string(), b0, u0));

        start = boundary;
        while start < graphemes.len()
            && graphemes[start].text.chars().all(|c| c == ' ' || c == '\t')
        {
            start += 1;
        }
    }

    if lines.is_empty() {
        lines.push((String::new(), 0, 0));
    }
    Ok(lines)
}

/// Builds effective display style runs for `input`.
fn build_display_style_runs(
    input: &TextLayoutInput,
    base_style: &EffectiveSpanStyle,
) -> Result<(String, Vec<DisplayStyleRun>), TextError> {
    let source_map = TextSourceMap::build(&input.text, input.text_case)?;
    let display = source_map.display_text.clone();

    if input.text_style_ranges.is_empty() {
        return Ok((
            display.clone(),
            vec![DisplayStyleRun {
                utf16_start: 0,
                utf16_end: utf16_len(&display),
                style: base_style.clone(),
            }],
        ));
    }

    let raw_u16_len = utf16_len(&input.text);
    let segments =
        slice_text_style_ranges(&input.text, &input.text_style_ranges, 0, raw_u16_len, true)?;

    let mut runs = Vec::with_capacity(segments.len());
    for seg in segments {
        let start = source_map
            .map_raw_to_display_utf16(seg.start)
            .unwrap_or(seg.start);
        let end = source_map
            .map_raw_to_display_utf16(seg.end)
            .unwrap_or(seg.end);
        let mut style = base_style.clone();
        style.apply_overrides(&seg.overrides);
        runs.push(DisplayStyleRun {
            utf16_start: start,
            utf16_end: end,
            style,
        });
    }
    Ok((display, runs))
}

/// Lays out a text block with full BiDi, script itemization, `rustybuzz` GSUB/GPOS shaping,
/// wrapping, alignment, `letterSpacing`, `lineHeight`, `textResize`, and optional `jitter`.
///
/// Mirrors `layoutText` in `engine/textLayout.js`.
pub fn layout_text(input: &TextLayoutInput, fonts: &FontRegistry) -> Result<ShapedText, TextError> {
    let font_size = layout_font_size(input.font_size);
    let base_style = EffectiveSpanStyle {
        font: input.font.clone(),
        font_size,
        letter_spacing: input.letter_spacing,
        kerning: input.kerning,
        ligatures: input.ligatures,
        tabular_numbers: input.tabular_numbers,
        fill: input.fill.clone(),
        rotation: 0.0,
        baseline_shift: 0.0,
        scale_x: 1.0,
        scale_y: 1.0,
    };

    let (text, style_runs) = build_display_style_runs(input, &base_style)?;
    let text = nfc_normalize(&text);
    let bidi = BidiContext::prepare(&text);
    let line_height = line_height_pixels(input.line_height, font_size);
    let limit = match input.text_resize {
        TextResize::WidthHeight => f64::INFINITY,
        TextResize::Fixed | TextResize::Height => input.width.max(0.0),
    };

    let mut shaped_lines: Vec<ShapedLine> = Vec::new();
    let mut para_byte_start = 0usize;
    let mut para_utf16_start = 0usize;

    for paragraph in text.split('\n') {
        let wrapped = wrap_paragraph(
            paragraph,
            limit,
            para_byte_start,
            para_utf16_start,
            &base_style,
            &style_runs,
            fonts,
            &bidi,
        )?;
        for (line_str, rel_b, rel_u16) in wrapped {
            let abs_b = para_byte_start + rel_b;
            let abs_u16 = para_utf16_start + rel_u16;
            let mut shaped = shape_line_runs(
                &line_str,
                abs_b,
                abs_u16,
                &base_style,
                &style_runs,
                fonts,
                &bidi,
            )?;

            if let Some(jitter) = input.jitter {
                for g in &mut shaped.glyphs {
                    if !g.outline.is_empty() {
                        let offset = letter_jitter_at(jitter, (abs_u16 + g.utf16_start) as u32);
                        g.rotation += offset.rotation;
                        g.shift += (offset.shift_percent / 100.0) * font_size;
                    }
                }
            }

            let nominal_height = line_height_pixels(input.line_height, shaped.font_size);
            shaped.line_height = if shaped.has_fallback {
                nominal_height.max(shaped.ascent + shaped.descent)
            } else {
                nominal_height
            };
            shaped_lines.push(shaped);
        }
        para_byte_start += paragraph.len() + 1;
        para_utf16_start += utf16_len(paragraph) + 1;
    }

    let natural_width = shaped_lines.iter().map(|l| l.width).fold(0.0f64, f64::max);
    let natural_height: f64 = shaped_lines.iter().map(|l| l.line_height).sum();

    let width = match input.text_resize {
        TextResize::WidthHeight => natural_width.ceil().max(1.0),
        TextResize::Fixed | TextResize::Height => input.width.max(0.0),
    };
    let height = match input.text_resize {
        TextResize::Fixed => input.height.max(0.0),
        TextResize::Height | TextResize::WidthHeight => natural_height.ceil().max(1.0),
    };

    let vertical_offset = match input.vertical_align {
        VerticalAlign::Bottom => height - natural_height,
        VerticalAlign::Middle => (height - natural_height) / 2.0,
        VerticalAlign::Top => 0.0,
    };

    let mut line_top = vertical_offset;
    for line in &mut shaped_lines {
        line.x = match input.text_align {
            TextAlign::Right => width - line.width,
            TextAlign::Center => (width - line.width) / 2.0,
            TextAlign::Left => 0.0,
        };
        line.y = line_top + (line.line_height - line.ascent - line.descent) / 2.0 + line.ascent;
        line_top += line.line_height;
    }

    Ok(ShapedText {
        text,
        width,
        height,
        natural_width,
        natural_height,
        font_size,
        line_height,
        lines: shaped_lines,
    })
}

/// Shapes and lays out text via `layout_text` and optionally warps glyphs onto `text_path`.
pub fn layout_text_with_path(
    input: &TextLayoutInput,
    text_path: Option<&kino_schema::TextPathSpec>,
    registry: &FontRegistry,
) -> Result<ShapedText, TextError> {
    let mut shaped = layout_text(input, registry)?;
    if let Some(spec) = text_path {
        crate::text_path::apply_text_path(&mut shaped, spec);
    }
    Ok(shaped)
}

/// Computes the intrinsic resized `(x, y, width, height)` box preserving alignment anchors,
/// mirroring `resizeTextLayer` in `engine/textLayout.js`.
pub fn resize_text_box(x: f64, y: f64, input: &TextLayoutInput, layout: &ShapedText) -> TextBox {
    if input.text_resize == TextResize::Fixed {
        return TextBox {
            x,
            y,
            width: input.width,
            height: input.height,
        };
    }
    let mut next_x = x;
    let mut next_y = y;
    if x.is_finite() && input.text_resize == TextResize::WidthHeight {
        let anchor = match input.text_align {
            TextAlign::Right => 1.0,
            TextAlign::Center => 0.5,
            TextAlign::Left => 0.0,
        };
        next_x += (input.width - layout.width) * anchor;
    }
    if y.is_finite() {
        let anchor = match input.vertical_align {
            VerticalAlign::Bottom => 1.0,
            VerticalAlign::Middle => 0.5,
            VerticalAlign::Top => 0.0,
        };
        next_y += (input.height - layout.height) * anchor;
    }
    TextBox {
        x: next_x,
        y: next_y,
        width: layout.width,
        height: layout.height,
    }
}

// ---------------------------------------------------------------------------
// Per-character, per-word, per-line, and layer unit geometry (textUnitGeometry.js)
// ---------------------------------------------------------------------------

fn word_ranges_utf16(line_text: &str) -> Vec<(String, usize, usize)> {
    let mut result = Vec::new();
    let bytes: Vec<(usize, char)> = line_text.char_indices().collect();
    let n = bytes.len();
    let mut i = 0usize;
    let mut u16_pos = 0usize;

    while i < n {
        if bytes[i].1.is_whitespace() {
            u16_pos += bytes[i].1.len_utf16();
            i += 1;
            continue;
        }
        let b_start = bytes[i].0;
        let u16_start = u16_pos;
        while i < n && !bytes[i].1.is_whitespace() {
            u16_pos += bytes[i].1.len_utf16();
            i += 1;
        }
        while i < n && bytes[i].1.is_whitespace() {
            u16_pos += bytes[i].1.len_utf16();
            i += 1;
        }
        let b_end = if i < n { bytes[i].0 } else { line_text.len() };
        result.push((line_text[b_start..b_end].to_string(), u16_start, u16_pos));
    }
    result
}

struct ExtentBox {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl ExtentBox {
    fn new() -> Self {
        Self {
            left: f64::INFINITY,
            top: f64::INFINITY,
            right: f64::NEG_INFINITY,
            bottom: f64::NEG_INFINITY,
        }
    }

    fn add_x(&mut self, a: f64, b: f64) {
        if a.is_finite() && b.is_finite() {
            self.left = self.left.min(a).min(b);
            self.right = self.right.max(a).max(b);
        }
    }

    fn add_y(&mut self, a: f64, b: f64) {
        if a.is_finite() && b.is_finite() {
            self.top = self.top.min(a).min(b);
            self.bottom = self.bottom.max(a).max(b);
        }
    }

    fn add_rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        if x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite() {
            self.add_x(x, x + w);
            self.add_y(y, y + h);
        }
    }

    fn add_glyph(&mut self, g: &ShapedGlyph) {
        self.add_x(g.x, g.x + g.advance);
        self.add_rect(
            g.x + g.bounds.x,
            g.y + g.bounds.y,
            g.bounds.width,
            g.bounds.height,
        );
    }

    fn add_line_cell(&mut self, layout_line_height: f64, line: &ShapedLine, include_advance: bool) {
        let leading = (layout_line_height - line.ascent - line.descent) / 2.0;
        self.add_y(
            line.y - line.ascent - leading,
            line.y + line.descent + leading,
        );
        if include_advance {
            self.add_x(line.x, line.x + line.width);
        }
    }

    fn finish(self, empty_x: f64) -> TextBox {
        let left = if self.left.is_finite() {
            self.left
        } else {
            empty_x
        };
        let top = if self.top.is_finite() { self.top } else { 0.0 };
        let right = if self.right.is_finite() {
            self.right
        } else {
            left
        };
        let bottom = if self.bottom.is_finite() {
            self.bottom
        } else {
            top
        };
        TextBox {
            x: left,
            y: top,
            width: (right - left).max(0.0),
            height: (bottom - top).max(0.0),
        }
    }
}

/// Computes `TextUnitBox` entries (bounds, baseline, pivot, glyph indices, placed glyphs)
/// for `layout` in the requested `mode` (`Layer`, `Letters`, `Words`, `Lines`).
///
/// Mirrors `textUnits` (`textLayout.js`) + `textUnitBounds` (`textUnitGeometry.js`).
pub fn text_units(layout: &ShapedText, mode: TextUnitMode) -> Vec<TextUnitBox> {
    if mode == TextUnitMode::Layer {
        let mut glyphs = Vec::new();
        let mut glyph_indices = Vec::new();
        let mut global_idx = 0usize;
        let mut extent = ExtentBox::new();
        extent.add_rect(0.0, 0.0, layout.width, layout.height);

        for line in &layout.lines {
            extent.add_line_cell(layout.line_height, line, true);
            for g in &line.glyphs {
                let mut placed = g.clone();
                placed.x += line.x;
                placed.y += line.y;
                extent.add_glyph(&placed);
                glyphs.push(placed);
                glyph_indices.push(global_idx);
                global_idx += 1;
            }
        }
        let bounds = extent.finish(0.0);
        let baseline = layout.lines.first().map_or(0.0, |l| l.y);
        return vec![TextUnitBox {
            text: layout.text.clone(),
            line_index: None,
            source_utf16_start: 0,
            source_utf16_end: usize::MAX,
            bounds,
            baseline,
            pivot: [
                bounds.x + bounds.width / 2.0,
                bounds.y + bounds.height / 2.0,
            ],
            glyph_indices,
            glyphs,
        }];
    }

    let mut units = Vec::new();
    let mut global_glyph_offset = 0usize;

    for (line_index, line) in layout.lines.iter().enumerate() {
        let ranges: Vec<(String, usize, usize)> = match mode {
            TextUnitMode::Letters => line
                .graphemes
                .iter()
                .map(|g| (g.text.clone(), g.utf16_start, g.utf16_end))
                .collect(),
            TextUnitMode::Words => word_ranges_utf16(&line.text),
            TextUnitMode::Lines | TextUnitMode::Layer => {
                vec![(line.text.clone(), 0, utf16_len(&line.text))]
            }
        };

        type LineUnitEntry = (String, usize, usize, Vec<usize>, Vec<ShapedGlyph>);
        let mut line_units: Vec<LineUnitEntry> = ranges
            .iter()
            .map(|(txt, s, e)| {
                (
                    txt.clone(),
                    line.utf16_start + s,
                    line.utf16_start + e,
                    Vec::new(),
                    Vec::new(),
                )
            })
            .collect();

        for (local_g_idx, g) in line.glyphs.iter().enumerate() {
            let unit_idx = match mode {
                TextUnitMode::Letters => Some(g.cluster),
                TextUnitMode::Words => {
                    let mut low = 0usize;
                    let mut high = ranges.len();
                    while low < high {
                        let mid = (low + high) / 2;
                        if ranges[mid].1 <= g.utf16_start {
                            low = mid + 1;
                        } else {
                            high = mid;
                        }
                    }
                    let idx = low.checked_sub(1);
                    idx.filter(|&i| g.utf16_start < ranges[i].2)
                }
                TextUnitMode::Lines | TextUnitMode::Layer => Some(0),
            };

            if let Some(idx) = unit_idx
                && let Some(u) = line_units.get_mut(idx)
            {
                let mut placed = g.clone();
                placed.x += line.x;
                placed.y += line.y;
                u.3.push(global_glyph_offset + local_g_idx);
                u.4.push(placed);
            }
        }

        for (text, src_start, src_end, glyph_indices, glyphs) in line_units {
            let mut extent = ExtentBox::new();
            let whole_line = src_start == line.utf16_start && text == line.text;
            extent.add_line_cell(layout.line_height, line, whole_line);
            for g in &glyphs {
                extent.add_glyph(g);
            }
            let bounds = extent.finish(line.x);
            units.push(TextUnitBox {
                text,
                line_index: Some(line_index),
                source_utf16_start: src_start,
                source_utf16_end: src_end,
                bounds,
                baseline: line.y,
                pivot: [
                    bounds.x + bounds.width / 2.0,
                    bounds.y + bounds.height / 2.0,
                ],
                glyph_indices,
                glyphs,
            });
        }

        global_glyph_offset += line.glyphs.len();
    }

    units
}

/// Bounded LRU cache of `ShapedText` layouts keyed by font registry version and layout inputs
/// (`MAX_CACHE_ENTRIES = 256`, mirroring `textLayout.js`).
pub struct TextLayoutCache {
    entries: LruCache<String, ShapedText>,
    hits: u64,
    misses: u64,
}

impl Default for TextLayoutCache {
    fn default() -> Self {
        Self::new(256)
    }
}

impl TextLayoutCache {
    pub fn new(capacity: usize) -> Self {
        let cap = NonZeroUsize::new(capacity.max(1)).unwrap();
        Self {
            entries: LruCache::new(cap),
            hits: 0,
            misses: 0,
        }
    }

    pub fn hits(&self) -> u64 {
        self.hits
    }

    pub fn misses(&self) -> u64 {
        self.misses
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns a cached layout or computes and stores it, ignoring box dimensions that
    /// auto-sizing ignores (`width-height` ignores both, `height` ignores height).
    pub fn get_or_layout(
        &mut self,
        input: &TextLayoutInput,
        fonts: &FontRegistry,
    ) -> Result<ShapedText, TextError> {
        let mut normalized_key_input = input.clone();
        match normalized_key_input.text_resize {
            TextResize::WidthHeight => {
                normalized_key_input.width = 0.0;
                normalized_key_input.height = 0.0;
            }
            TextResize::Height => {
                normalized_key_input.height = 0.0;
            }
            TextResize::Fixed => {}
        }
        let key = format!(
            "{}:{}",
            fonts.version(),
            serde_json::to_string(&normalized_key_input).unwrap_or_default()
        );
        if let Some(hit) = self.entries.get(&key) {
            self.hits += 1;
            return Ok(hit.clone());
        }
        self.misses += 1;
        let shaped = layout_text(input, fonts)?;
        self.entries.put(key, shaped.clone());
        Ok(shaped)
    }
}

/// Returns placed glyphs in `layout` belonging to `unit`'s character range `[source_utf16_start, source_utf16_end)`,
/// matching `unitGlyphs` in `engine/textLayout.js`.
pub fn unit_glyphs(layout: &ShapedText, unit: &TextUnitBox) -> Vec<ShapedGlyph> {
    let from = unit.source_utf16_start;
    let to = unit.source_utf16_end;
    if to <= from {
        return Vec::new();
    }
    let mut glyphs = Vec::new();
    for line in &layout.lines {
        if line.utf16_start >= to || line.utf16_end < from {
            continue;
        }
        for g in &line.glyphs {
            let source = line.utf16_start + g.utf16_start;
            if source >= from && source < to {
                let mut placed = g.clone();
                placed.x += line.x;
                placed.y += line.y;
                glyphs.push(placed);
            }
        }
    }
    glyphs
}
