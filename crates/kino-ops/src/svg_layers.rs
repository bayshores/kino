//! Converts `kino_geom::svg_import::ImportedSvgDocument` into normalized kino `Layer`s.

use kino_geom::paint::{GradientKind as GeomGradientKind, Paint as GeomPaint};
use kino_geom::svg_import::{
    import_svg, ImportedSvgDocument, ImportedSvgItem, ImportedSvgKind, SvgImportOptions,
    TextAlign as GeomTextAlign, TextStyleRange as GeomTextStyleRange,
};
use kino_schema::{
    create_layer_with_id, FillRule, FontStyle, Gradient, GradientStop, GradientType, Layer,
    LayerType, Paint, PathBounds, TextAlign, TextRangeStyle, TextResize, TextStyleRange,
};

use crate::OpsError;

/// Convert a `kino_geom::paint::Paint` into a `kino_schema::Paint`.
pub fn geom_paint_to_schema(paint: &GeomPaint) -> Paint {
    match paint {
        GeomPaint::Solid(color) => Paint::Solid(color.clone()),
        GeomPaint::Gradient(g) => Paint::Gradient(Gradient {
            kind: match g.kind {
                GeomGradientKind::Linear => GradientType::Linear,
                GeomGradientKind::Radial => GradientType::Radial,
            },
            angle: g.angle,
            stops: g
                .stops
                .iter()
                .map(|s| GradientStop {
                    id: None,
                    offset: s.offset,
                    color: s.color.clone(),
                    extra: Default::default(),
                })
                .collect(),
            extra: Default::default(),
        }),
    }
}

fn geom_text_align_to_schema(align: GeomTextAlign) -> TextAlign {
    match align {
        GeomTextAlign::Left => TextAlign::Left,
        GeomTextAlign::Center => TextAlign::Center,
        GeomTextAlign::Right => TextAlign::Right,
    }
}

fn geom_font_style_to_schema(style: &str) -> FontStyle {
    if style.eq_ignore_ascii_case("italic") || style.eq_ignore_ascii_case("oblique") {
        FontStyle::Italic
    } else {
        FontStyle::Normal
    }
}

fn geom_text_ranges_to_schema(ranges: &[GeomTextStyleRange]) -> Option<Vec<TextStyleRange>> {
    if ranges.is_empty() {
        return None;
    }
    Some(
        ranges
            .iter()
            .map(|r| TextStyleRange {
                start: r.start,
                end: r.end,
                style: TextRangeStyle {
                    font_family: r.style.font_family.clone(),
                    font_source: None,
                    font_weight: r.style.font_weight,
                    font_style: r
                        .style
                        .font_style
                        .as_deref()
                        .map(geom_font_style_to_schema),
                    font_size: r.style.font_size,
                    fill: r.style.fill.as_ref().map(geom_paint_to_schema),
                    letter_spacing: r.style.letter_spacing,
                    rotation: None,
                    baseline_shift: None,
                    scale_x: None,
                    scale_y: None,
                    extra: Default::default(),
                },
            })
            .collect(),
    )
}

/// Convert a single `ImportedSvgItem` into a normalized `kino_schema::Layer`.
pub fn svg_item_to_layer(item: &ImportedSvgItem) -> Layer {
    let layer_type = match &item.kind {
        ImportedSvgKind::Group => LayerType::Group,
        ImportedSvgKind::Rectangle { .. } => LayerType::Rectangle,
        ImportedSvgKind::Ellipse => LayerType::Ellipse,
        ImportedSvgKind::Path { .. } => LayerType::Path,
        ImportedSvgKind::Text { .. } => LayerType::Text,
    };

    let mut layer = create_layer_with_id(layer_type, &item.id);
    layer.name = item.name.clone();
    layer.parent_id = item.parent_id.clone();
    layer.x = item.x;
    layer.y = item.y;
    layer.width = item.width.max(0.001);
    layer.height = item.height.max(0.001);
    layer.rotation = item.rotation;
    layer.scale_x = item.scale_x;
    layer.scale_y = item.scale_y;
    layer.skew_x = item.skew_x;
    layer.opacity = item.opacity.clamp(0.0, 1.0);
    layer.visible = item.visible;
    layer.blend_mode = item.blend_mode.clone();
    layer.fill = geom_paint_to_schema(&item.fill);
    layer.fill_enabled = item.fill_enabled;
    layer.stroke = geom_paint_to_schema(&item.stroke);
    layer.stroke_width = item.stroke_width.max(0.0);

    match &item.kind {
        ImportedSvgKind::Group => {
            layer.fill_enabled = false;
            layer.stroke_width = 0.0;
        }
        ImportedSvgKind::Rectangle { radius } => {
            layer.radius = radius.max(0.0);
        }
        ImportedSvgKind::Ellipse => {}
        ImportedSvgKind::Path {
            path,
            fill_rule,
            path_bounds,
        } => {
            layer.path = path.clone();
            layer.fill_rule = Some(if fill_rule.eq_ignore_ascii_case("evenodd") {
                FillRule::Evenodd
            } else {
                FillRule::Nonzero
            });
            layer.path_bounds = Some(PathBounds {
                x: Some(path_bounds.x),
                y: Some(path_bounds.y),
                width: path_bounds.width.max(0.001),
                height: path_bounds.height.max(0.001),
            });
        }
        ImportedSvgKind::Text {
            text,
            font_size,
            font_weight,
            font_family,
            font_style,
            letter_spacing,
            line_height,
            text_align,
            text_style_ranges,
        } => {
            layer.text = text.clone();
            layer.font_size = font_size.max(0.1);
            layer.font_weight = font_weight.clamp(1.0, 1000.0);
            layer.font_family = if font_family.is_empty() {
                "Inter".to_string()
            } else {
                font_family.clone()
            };
            layer.font_style = geom_font_style_to_schema(font_style);
            layer.letter_spacing = *letter_spacing;
            layer.line_height = line_height.clamp(0.01, 100.0);
            layer.text_align = geom_text_align_to_schema(*text_align);
            layer.text_resize = TextResize::Fixed;
            layer.text_style_ranges = geom_text_ranges_to_schema(text_style_ranges);
        }
    }

    layer
}

/// Convert an `ImportedSvgDocument` into normalized kino `Layer`s, preserving parent/child order.
pub fn svg_document_to_layers(doc: &ImportedSvgDocument) -> Vec<Layer> {
    doc.items.iter().map(svg_item_to_layer).collect()
}

/// Result of importing raw SVG markup directly into normalized kino layers.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedSvgLayers {
    pub width: f64,
    pub height: f64,
    pub layers: Vec<Layer>,
    pub warnings: Vec<String>,
}

/// Parse and safely import SVG XML directly into normalized kino `Layer`s.
pub fn import_svg_to_layers(
    svg_source: &str,
    options: &SvgImportOptions,
) -> Result<ImportedSvgLayers, OpsError> {
    let imported = import_svg(svg_source, options)
        .map_err(|e| OpsError::Operation(e.to_string()))?;
    let layers = svg_document_to_layers(&imported);
    Ok(ImportedSvgLayers {
        width: imported.width,
        height: imported.height,
        layers,
        warnings: imported.warnings,
    })
}
