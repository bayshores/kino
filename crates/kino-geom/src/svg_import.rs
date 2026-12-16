//! Safe SVG importer using `roxmltree`.
//!
//! Ports `engine/svgImport.js`, `engine/svgStyle.js`, and `engine/svgText.js` with strict
//! security and size limits.

use std::collections::HashMap;

use roxmltree::{Document, Node, ParsingOptions};
use serde::{Deserialize, Serialize};

use crate::GeomError;
use crate::bounds::BoundingBox;
use crate::matrix::{Affine2D, Point, transform_properties};
use crate::paint::{
    GradientKind, GradientPaint, GradientStop, Paint, named_color, parse_css_color,
};
use crate::path::{Contour, CubicSegment, contour_bounds, parse_path, serialize_path};

pub const SVG_NS: &str = "http://www.w3.org/2000/svg";
pub const MAX_SOURCE_BYTES: usize = 10 * 1024 * 1024;
pub const MAX_ELEMENTS: usize = 20_000;
pub const MAX_DEPTH: usize = 128;
pub const MAX_IMPORTED_ITEMS: usize = 5_000;

const LETTER_SPACING_LIMIT: f64 = 10_000_000.0;

/// Options for importing an SVG document.
#[derive(Debug, Clone, Default)]
pub struct SvgImportOptions {
    pub name: Option<String>,
    pub explicit_name: bool,
}

/// Text alignment derived from SVG `text-anchor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// Style overrides applied to a character range inside imported `<text>`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TextStyleDelta {
    pub font_family: Option<String>,
    pub font_weight: Option<f64>,
    pub font_style: Option<String>,
    pub font_size: Option<f64>,
    pub fill: Option<Paint>,
    pub letter_spacing: Option<f64>,
}

impl TextStyleDelta {
    pub fn is_empty(&self) -> bool {
        self.font_family.is_none()
            && self.font_weight.is_none()
            && self.font_style.is_none()
            && self.font_size.is_none()
            && self.fill.is_none()
            && self.letter_spacing.is_none()
    }
}

/// A styled text range (byte/UTF-16 character offsets into the text string).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextStyleRange {
    pub start: usize,
    pub end: usize,
    pub style: TextStyleDelta,
}

/// Kind-specific payload for an imported SVG item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ImportedSvgKind {
    Group,
    Rectangle {
        radius: f64,
    },
    Ellipse,
    Path {
        path: String,
        fill_rule: String,
        path_bounds: BoundingBox,
    },
    Text {
        text: String,
        font_size: f64,
        font_weight: f64,
        font_family: String,
        font_style: String,
        letter_spacing: f64,
        line_height: f64,
        text_align: TextAlign,
        text_style_ranges: Vec<TextStyleRange>,
    },
}

/// One imported SVG layer/item in flattened parent-child order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportedSvgItem {
    pub id: String,
    pub parent_id: Option<String>,
    pub name: String,
    pub kind: ImportedSvgKind,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub rotation: f64,
    pub scale_x: f64,
    pub scale_y: f64,
    pub skew_x: f64,
    pub opacity: f64,
    pub visible: bool,
    pub blend_mode: String,
    pub fill: Paint,
    pub fill_enabled: bool,
    pub stroke: Paint,
    pub stroke_width: f64,
}

/// Result of importing an SVG document safely.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportedSvgDocument {
    pub width: f64,
    pub height: f64,
    pub items: Vec<ImportedSvgItem>,
    pub warnings: Vec<String>,
}

fn fail(msg: impl Into<String>) -> GeomError {
    GeomError::InvalidSvg(format!("SVG import: {}", msg.into()))
}

fn push_warning(warnings: &mut Vec<String>, msg: impl Into<String>) {
    let s = msg.into();
    if !warnings.iter().any(|w| w == &s) {
        warnings.push(s);
    }
}

fn is_blocked_tag(tag: &str) -> bool {
    matches!(
        tag,
        "script"
            | "foreignObject"
            | "use"
            | "image"
            | "animate"
            | "animateMotion"
            | "animateTransform"
            | "set"
            | "style"
    )
}

fn is_effect_tag(tag: &str) -> bool {
    matches!(
        tag,
        "clipPath" | "filter" | "mask" | "pattern" | "marker" | "symbol"
    )
}

fn is_supported_tag(tag: &str) -> bool {
    matches!(
        tag,
        "svg"
            | "g"
            | "defs"
            | "title"
            | "desc"
            | "metadata"
            | "linearGradient"
            | "radialGradient"
            | "stop"
            | "rect"
            | "circle"
            | "ellipse"
            | "line"
            | "polygon"
            | "polyline"
            | "path"
            | "text"
            | "tspan"
            | "a"
    )
}

fn is_non_rendered_tag(tag: &str) -> bool {
    matches!(
        tag,
        "defs" | "title" | "desc" | "metadata" | "linearGradient" | "radialGradient" | "stop"
    )
}

fn is_presentation_property(key: &str) -> bool {
    matches!(
        key,
        "color"
            | "display"
            | "fill"
            | "fill-opacity"
            | "fill-rule"
            | "font-family"
            | "font-size"
            | "font-style"
            | "font-weight"
            | "letter-spacing"
            | "mix-blend-mode"
            | "opacity"
            | "stroke"
            | "stroke-dasharray"
            | "stroke-dashoffset"
            | "stroke-linecap"
            | "stroke-linejoin"
            | "stroke-miterlimit"
            | "stroke-opacity"
            | "stroke-width"
            | "stop-color"
            | "stop-opacity"
            | "text-anchor"
            | "visibility"
            | "dominant-baseline"
            | "line-height"
    )
}

fn is_inherited_property(key: &str) -> bool {
    matches!(
        key,
        "color"
            | "fill"
            | "fill-opacity"
            | "fill-rule"
            | "font-family"
            | "font-size"
            | "font-style"
            | "font-weight"
            | "letter-spacing"
            | "stroke"
            | "stroke-dasharray"
            | "stroke-dashoffset"
            | "stroke-linecap"
            | "stroke-linejoin"
            | "stroke-miterlimit"
            | "stroke-opacity"
            | "stroke-width"
            | "text-anchor"
            | "visibility"
            | "dominant-baseline"
            | "line-height"
    )
}

fn is_allowed_attribute(name: &str) -> bool {
    matches!(
        name,
        "id" | "xmlns"
            | "xmlns:xlink"
            | "x"
            | "y"
            | "width"
            | "height"
            | "x1"
            | "y1"
            | "x2"
            | "y2"
            | "cx"
            | "cy"
            | "r"
            | "rx"
            | "ry"
            | "fx"
            | "fy"
            | "points"
            | "d"
            | "transform"
            | "viewBox"
            | "preserveAspectRatio"
            | "style"
            | "class"
            | "fill"
            | "fill-opacity"
            | "fill-rule"
            | "stroke"
            | "stroke-opacity"
            | "stroke-width"
            | "stroke-linecap"
            | "stroke-linejoin"
            | "stroke-miterlimit"
            | "stroke-dasharray"
            | "stroke-dashoffset"
            | "opacity"
            | "display"
            | "visibility"
            | "font-family"
            | "font-size"
            | "font-weight"
            | "font-style"
            | "letter-spacing"
            | "text-anchor"
            | "dominant-baseline"
            | "color"
            | "mix-blend-mode"
            | "offset"
            | "stop-color"
            | "stop-opacity"
            | "gradientUnits"
            | "gradientTransform"
            | "spreadMethod"
            | "href"
            | "xlink:href"
    )
}

fn is_supported_blend_mode(mode: &str) -> bool {
    matches!(
        mode,
        "normal"
            | "multiply"
            | "screen"
            | "overlay"
            | "darken"
            | "lighten"
            | "color-dodge"
            | "color-burn"
            | "hard-light"
            | "soft-light"
            | "difference"
            | "exclusion"
            | "hue"
            | "saturation"
            | "color"
            | "luminosity"
    )
}

fn finite_number(raw: &str, label: &str, min: f64, max: f64) -> Result<f64, GeomError> {
    let number: f64 = raw.trim().parse().map_err(|_| {
        fail(format!(
            "{label} must be a finite number from {min} to {max}."
        ))
    })?;
    if !number.is_finite() || number < min || number > max {
        return Err(fail(format!(
            "{label} must be a finite number from {min} to {max}."
        )));
    }
    Ok(number)
}

fn parse_number_list(value: &str, label: &str) -> Result<Vec<f64>, GeomError> {
    let replaced = value.replace(',', " ");
    let tokens: Vec<&str> = replaced.split_whitespace().collect();
    if tokens.is_empty() {
        return Err(fail(format!("{label} contains invalid numbers.")));
    }
    if tokens.len() > 20_000 {
        return Err(fail(format!(
            "{label} contains too many coordinate values."
        )));
    }
    let mut out = Vec::with_capacity(tokens.len());
    for tok in tokens {
        out.push(finite_number(tok, label, -1_000_000.0, 1_000_000.0)?);
    }
    Ok(out)
}

fn parse_length(
    value: Option<&str>,
    fallback: f64,
    axis_size: f64,
    label: &str,
    allow_percent: bool,
) -> Result<f64, GeomError> {
    let Some(raw) = value else {
        return Ok(fallback);
    };
    let s = raw.trim();
    if s.is_empty() {
        return Ok(fallback);
    }
    let lower = s.to_ascii_lowercase();
    let (num_str, unit) = if let Some(n) = lower.strip_suffix("px") {
        (n, "px")
    } else if let Some(n) = lower.strip_suffix("pt") {
        (n, "pt")
    } else if let Some(n) = lower.strip_suffix("pc") {
        (n, "pc")
    } else if let Some(n) = lower.strip_suffix("mm") {
        (n, "mm")
    } else if let Some(n) = lower.strip_suffix("cm") {
        (n, "cm")
    } else if let Some(n) = lower.strip_suffix("in") {
        (n, "in")
    } else if let Some(n) = lower.strip_suffix('%') {
        (n, "%")
    } else {
        (lower.as_str(), "")
    };
    if num_str.is_empty() || num_str.ends_with(|c: char| c.is_whitespace()) {
        return Err(fail(format!("{label} uses an unsupported length unit.")));
    }
    let mut result = finite_number(num_str, label, -1_000_000.0, 1_000_000.0)
        .map_err(|_| fail(format!("{label} uses an unsupported length unit.")))?;
    match unit {
        "%" => {
            if !allow_percent {
                return Err(fail(format!("{label} cannot use a percentage here.")));
            }
            result = (result / 100.0) * axis_size;
        }
        "pt" => result *= 96.0 / 72.0,
        "pc" => result *= 16.0,
        "mm" => result *= 96.0 / 25.4,
        "cm" => result *= 96.0 / 2.54,
        "in" => result *= 96.0,
        _ => {}
    }
    if !result.is_finite() || result.abs() > 1_000_000.0 {
        return Err(fail(format!("{label} is outside the supported range.")));
    }
    Ok(result)
}

/// Parses an SVG `transform` attribute string into an `Affine2D`.
pub fn parse_svg_transform(value: Option<&str>) -> Result<Affine2D, GeomError> {
    let Some(raw) = value else {
        return Ok(Affine2D::IDENTITY);
    };
    let source = raw.trim();
    if source.is_empty() {
        return Ok(Affine2D::IDENTITY);
    }

    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut cursor = 0;
    let mut matrix = Affine2D::IDENTITY;
    let mut parsed_any = false;

    while cursor < len {
        while cursor < len && (bytes[cursor].is_ascii_whitespace() || bytes[cursor] == b',') {
            cursor += 1;
        }
        if cursor >= len {
            break;
        }
        let name_start = cursor;
        while cursor < len && bytes[cursor].is_ascii_alphabetic() {
            cursor += 1;
        }
        if cursor == name_start {
            return Err(fail("transform contains unsupported syntax."));
        }
        let name = &source[name_start..cursor];
        while cursor < len && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= len || bytes[cursor] != b'(' {
            return Err(fail("transform contains unsupported syntax."));
        }
        cursor += 1;
        let args_start = cursor;
        while cursor < len && bytes[cursor] != b')' {
            cursor += 1;
        }
        if cursor >= len || bytes[cursor] != b')' {
            return Err(fail("transform contains unsupported syntax."));
        }
        let args_str = &source[args_start..cursor];
        cursor += 1;

        let args = parse_number_list(args_str, "transform")?;
        let next = match (name, args.len()) {
            ("matrix", 6) => Affine2D([args[0], args[1], args[2], args[3], args[4], args[5]]),
            ("translate", 1) => Affine2D::translate(args[0], 0.0),
            ("translate", 2) => Affine2D::translate(args[0], args[1]),
            ("scale", 1) => Affine2D::scale(args[0], args[0]),
            ("scale", 2) => Affine2D::scale(args[0], args[1]),
            ("rotate", 1) => Affine2D::rotate_deg(args[0]),
            ("rotate", 3) => Affine2D::rotate_around_deg(args[0], args[1], args[2]),
            ("skewX", 1) => Affine2D::skew_x_deg(args[0]),
            ("skewY", 1) => Affine2D::skew_y_deg(args[0]),
            _ => {
                return Err(fail(format!(
                    "transform function {name} is unsupported or has the wrong arguments."
                )));
            }
        };
        matrix = matrix.multiply(next);
        parsed_any = true;
    }

    if !parsed_any {
        return Err(fail("transform contains unsupported syntax."));
    }
    if matrix
        .0
        .iter()
        .any(|v| !v.is_finite() || v.abs() > 1_000_000.0)
    {
        return Err(fail("transform exceeds the supported range."));
    }
    Ok(matrix)
}

fn parse_svg_color(value: &str, label: &str) -> Result<(String, f64), GeomError> {
    let source = value.trim().to_ascii_lowercase();
    if source == "none" || source == "transparent" {
        return Ok(("#000000".to_string(), 0.0));
    }
    let resolved = named_color(&source).unwrap_or(source.as_str());
    if let Some(rgba) = parse_css_color(resolved) {
        let base = format!("#{:02x}{:02x}{:02x}", rgba.r, rgba.g, rgba.b);
        let alpha = if rgba.has_alpha {
            (rgba.a as f64) / 255.0
        } else {
            1.0
        };
        return Ok((base, alpha));
    }
    Err(fail(format!(
        "{label} uses an unsupported color value ({}).",
        if source.is_empty() { "empty" } else { &source }
    )))
}

fn with_opacity(color_value: &str, opacity: f64, label: &str) -> Result<String, GeomError> {
    let (base, alpha) = parse_svg_color(color_value, label)?;
    let op = opacity.clamp(0.0, 1.0);
    let combined = ((alpha * op * 255.0) + 0.5).floor().clamp(0.0, 255.0) as u8;
    Ok(format!("{base}{combined:02x}"))
}

fn parse_opacity(style: &HashMap<String, String>, property: &str) -> Result<f64, GeomError> {
    let raw = style.get(property).map(|s| s.trim()).unwrap_or("1");
    if let Some(pct) = raw.strip_suffix('%') {
        Ok(finite_number(pct, property, 0.0, 100.0)? / 100.0)
    } else {
        finite_number(raw, property, 0.0, 1.0)
    }
}

fn parse_style_attribute(
    node: Node<'_, '_>,
    warnings: &mut Vec<String>,
) -> HashMap<String, String> {
    let mut result = HashMap::new();
    let Some(raw) = node.attribute("style") else {
        return result;
    };
    for decl in raw.split(';') {
        if decl.trim().is_empty() {
            continue;
        }
        let Some(colon) = decl.find(':') else {
            push_warning(warnings, "An inline style declaration could not be parsed.");
            continue;
        };
        if colon < 1 {
            push_warning(warnings, "An inline style declaration could not be parsed.");
            continue;
        }
        let key = decl[..colon].trim().to_ascii_lowercase();
        let mut val = decl[colon + 1..].trim().to_string();
        if let Some(idx) = val.to_ascii_lowercase().rfind("!important") {
            let after = val[idx + 10..].trim();
            if after.is_empty() {
                val = val[..idx].trim_end().to_string();
            }
        }
        if !is_presentation_property(&key) {
            push_warning(
                warnings,
                format!("Inline style property \"{key}\" is not represented in the layer model."),
            );
            continue;
        }
        result.insert(key, val);
    }
    result
}

fn default_style_entries() -> [(&'static str, &'static str); 22] {
    [
        ("color", "black"),
        ("fill", "black"),
        ("fill-opacity", "1"),
        ("fill-rule", "nonzero"),
        ("font-family", "Arial"),
        ("font-size", "16"),
        ("font-style", "normal"),
        ("font-weight", "400"),
        ("letter-spacing", "0"),
        ("opacity", "1"),
        ("stroke", "none"),
        ("stroke-dasharray", "none"),
        ("stroke-dashoffset", "0"),
        ("stroke-linecap", "butt"),
        ("stroke-linejoin", "miter"),
        ("stroke-miterlimit", "4"),
        ("stroke-opacity", "1"),
        ("stroke-width", "1"),
        ("text-anchor", "start"),
        ("visibility", "visible"),
        ("dominant-baseline", "auto"),
        ("mix-blend-mode", "normal"),
    ]
}

fn style_for(
    node: Node<'_, '_>,
    inherited: &HashMap<String, String>,
    warnings: &mut Vec<String>,
) -> HashMap<String, String> {
    let mut style = HashMap::new();
    for (k, v) in inherited {
        if is_inherited_property(k) {
            style.insert(k.clone(), v.clone());
        }
    }
    for attr in node.attributes() {
        let key = attr.name();
        if is_presentation_property(key) {
            style.insert(key.to_string(), attr.value().trim().to_string());
        }
    }
    for (k, v) in parse_style_attribute(node, warnings) {
        style.insert(k, v);
    }
    let keys: Vec<String> = style.keys().cloned().collect();
    for k in keys {
        if style.get(&k).map(|v| v.as_str()) == Some("inherit")
            && let Some(parent_val) = inherited.get(&k)
        {
            style.insert(k, parent_val.clone());
        }
    }
    let fill_rule = style
        .get("fill-rule")
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|| "nonzero".to_string());
    let resolved_fill_rule = if fill_rule == "inherit" {
        inherited
            .get("fill-rule")
            .cloned()
            .unwrap_or_else(|| "nonzero".to_string())
    } else if fill_rule == "nonzero" || fill_rule == "evenodd" {
        fill_rule
    } else {
        push_warning(
            warnings,
            "SVG fill-rule values other than nonzero and evenodd are ignored.",
        );
        inherited
            .get("fill-rule")
            .cloned()
            .unwrap_or_else(|| "nonzero".to_string())
    };
    style.insert("fill-rule".to_string(), resolved_fill_rule);

    for (k, fallback) in default_style_entries() {
        style
            .entry(k.to_string())
            .or_insert_with(|| fallback.to_string());
    }
    style
}

fn validate_attributes(node: Node<'_, '_>, warnings: &mut Vec<String>) -> Result<(), GeomError> {
    for attr in node.attributes() {
        let name = attr.name();
        if is_allowed_attribute(name)
            || name.starts_with("data-")
            || name.starts_with("aria-")
            || name == "role"
        {
            continue;
        }
        if name == "transform-origin" || name == "transform-box" {
            return Err(fail(format!(
                "{name} is not represented by the layer transform model."
            )));
        }
        push_warning(
            warnings,
            format!("Attribute \"{name}\" is not represented in the imported layers."),
        );
    }
    Ok(())
}

fn parse_offset(value: &str, label: &str) -> Result<f64, GeomError> {
    let s = value.trim();
    if let Some(pct) = s.strip_suffix('%') {
        Ok((finite_number(pct, label, -1_000_000.0, 1_000_000.0)? / 100.0).clamp(0.0, 1.0))
    } else {
        Ok(finite_number(s, label, -1_000_000.0, 1_000_000.0)?.clamp(0.0, 1.0))
    }
}

fn gradient_number(node: Node<'_, '_>, name: &str, fallback: f64) -> Result<f64, GeomError> {
    let Some(val) = node.attribute(name) else {
        return Ok(fallback);
    };
    let s = val.trim();
    if let Some(pct) = s.strip_suffix('%') {
        Ok(finite_number(pct, name, -1_000_000.0, 1_000_000.0)? / 100.0)
    } else {
        finite_number(s, name, -1_000_000.0, 1_000_000.0)
    }
}

fn is_identity_gradient_transform(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() {
        return true;
    }
    let Some(inner) = s.strip_prefix("matrix(").and_then(|r| r.strip_suffix(')')) else {
        return false;
    };
    let Ok(nums) = parse_number_list(inner, "gradientTransform") else {
        return false;
    };
    nums.len() == 6
        && nums[0] == 1.0
        && nums[1] == 0.0
        && nums[2] == 0.0
        && nums[3] == 1.0
        && nums[4] == 0.0
        && nums[5] == 0.0
}

fn parse_gradient(
    node: Node<'_, '_>,
    warnings: &mut Vec<String>,
) -> Result<GradientPaint, GeomError> {
    let tag = node.tag_name().name();
    let kind = if tag == "linearGradient" {
        GradientKind::Linear
    } else {
        GradientKind::Radial
    };
    for attr in node.attributes() {
        let lower = attr.name().to_ascii_lowercase();
        if lower == "href" || lower == "xlink:href" {
            return Err(fail("Gradient references (href) are unsupported."));
        }
    }
    if node
        .attribute("gradientUnits")
        .unwrap_or("objectBoundingBox")
        != "objectBoundingBox"
    {
        return Err(fail(
            "userSpaceOnUse gradients cannot be represented faithfully.",
        ));
    }
    if let Some(tr) = node.attribute("gradientTransform")
        && !is_identity_gradient_transform(tr)
    {
        return Err(fail(
            "gradientTransform cannot be represented by this layer model.",
        ));
    }
    if node.attribute("spreadMethod").unwrap_or("pad") != "pad" {
        return Err(fail("Only pad-spread gradients are supported."));
    }

    let mut stops: Vec<GradientStop> = Vec::new();
    for child in node.children().filter(|c| c.is_element()) {
        if child.tag_name().name() != "stop" {
            return Err(fail(
                "Gradient children other than color stops are unsupported.",
            ));
        }
        validate_attributes(child, warnings)?;
        let mut stop_style = HashMap::new();
        for attr in child.attributes() {
            stop_style.insert(attr.name().to_string(), attr.value().to_string());
        }
        for (k, v) in parse_style_attribute(child, warnings) {
            stop_style.insert(k, v);
        }
        let offset = parse_offset(
            stop_style.get("offset").map(|s| s.as_str()).unwrap_or("0"),
            "gradient stop offset",
        )?;
        let color_val = stop_style
            .get("stop-color")
            .or_else(|| stop_style.get("stopColor"))
            .map(|s| s.as_str())
            .unwrap_or("black");
        let opacity_str = stop_style
            .get("stop-opacity")
            .or_else(|| stop_style.get("stopOpacity"))
            .map(|s| s.as_str())
            .unwrap_or("1");
        let mut op_map = HashMap::new();
        op_map.insert("opacity".to_string(), opacity_str.to_string());
        let opacity = parse_opacity(&op_map, "opacity")?;
        let color = with_opacity(color_val, opacity, "gradient stop color")?;
        if let Some(last) = stops.last()
            && offset < last.offset
        {
            return Err(fail("Gradient stop offsets must be ordered."));
        }
        stops.push(GradientStop { offset, color });
    }
    if stops.len() < 2 {
        return Err(fail("A used gradient must have at least two color stops."));
    }

    if kind == GradientKind::Linear {
        let x1 = gradient_number(node, "x1", 0.0)?;
        let y1 = gradient_number(node, "y1", 0.0)?;
        let x2 = gradient_number(node, "x2", 1.0)?;
        let y2 = gradient_number(node, "y2", 0.0)?;
        let dx = x2 - x1;
        let dy = y2 - y1;
        let len = dx.hypot(dy);
        let denom = if len == 0.0 { 1.0 } else { len };
        let axis_center =
            ((x1 + x2) / 2.0 - 0.5) * (dx / denom) + ((y1 + y2) / 2.0 - 0.5) * (dy / denom);
        if axis_center.abs() > 1e-6 || (len - 1.0).abs() > 1e-6 {
            return Err(fail(
                "Only centered, full-span linear gradients can be imported faithfully.",
            ));
        }
        return Ok(GradientPaint {
            kind,
            angle: dy.atan2(dx) * 180.0 / std::f64::consts::PI,
            stops,
        });
    }

    let cx = gradient_number(node, "cx", 0.5)?;
    let cy = gradient_number(node, "cy", 0.5)?;
    let r = gradient_number(node, "r", 0.5)?;
    let fx = gradient_number(node, "fx", cx)?;
    let fy = gradient_number(node, "fy", cy)?;
    if (cx - 0.5).abs() > 1e-6
        || (cy - 0.5).abs() > 1e-6
        || (r - 0.5).abs() > 1e-6
        || (fx - 0.5).abs() > 1e-6
        || (fy - 0.5).abs() > 1e-6
    {
        return Err(fail(
            "Only centered, full-span radial gradients can be imported faithfully.",
        ));
    }
    Ok(GradientPaint {
        kind,
        angle: 0.0,
        stops,
    })
}

fn collect_gradients(
    root: Node<'_, '_>,
    warnings: &mut Vec<String>,
) -> Result<HashMap<String, GradientPaint>, GeomError> {
    let mut gradients = HashMap::new();
    fn visit(
        node: Node<'_, '_>,
        gradients: &mut HashMap<String, GradientPaint>,
        warnings: &mut Vec<String>,
    ) -> Result<(), GeomError> {
        if !node.is_element() {
            return Ok(());
        }
        let tag = node.tag_name().name();
        if tag == "linearGradient" || tag == "radialGradient" {
            validate_attributes(node, warnings)?;
            let id = node
                .attribute("id")
                .filter(|s| !s.is_empty())
                .ok_or_else(|| fail("Gradients need an id."))?;
            if gradients.contains_key(id) {
                return Err(fail(format!("Gradient id \"{id}\" is duplicated.")));
            }
            gradients.insert(id.to_string(), parse_gradient(node, warnings)?);
            return Ok(());
        }
        for child in node.children().filter(|c| c.is_element()) {
            visit(child, gradients, warnings)?;
        }
        Ok(())
    }
    visit(root, &mut gradients, warnings)?;
    Ok(gradients)
}

fn parse_url_id(source: &str) -> Option<&str> {
    let trimmed = source.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("url(") || !trimmed.ends_with(')') {
        return None;
    }
    let inner = trimmed[4..trimmed.len() - 1].trim();
    let unquoted = inner
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .or_else(|| inner.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
        .unwrap_or(inner);
    let id = unquoted.strip_prefix('#')?;
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    {
        return None;
    }
    Some(id)
}

fn gradient_paint(
    style: &HashMap<String, String>,
    gradients: &HashMap<String, GradientPaint>,
    property: &str,
    opacity_property: &str,
) -> Result<Paint, GeomError> {
    let value = style.get(property).map(|s| s.trim()).unwrap_or("black");
    let opacity = parse_opacity(style, opacity_property)?;
    if value == "currentColor" {
        let color = style.get("color").map(|s| s.as_str()).unwrap_or("black");
        return Ok(Paint::Solid(with_opacity(color, opacity, property)?));
    }
    if let Some(id) = parse_url_id(value) {
        if property == "stroke" {
            return Err(fail(
                "Gradient strokes are not represented by the current layer model.",
            ));
        }
        let grad = gradients.get(id).ok_or_else(|| {
            fail(format!(
                "{property} references an unknown or unsupported paint server."
            ))
        })?;
        if opacity == 1.0 {
            return Ok(Paint::Gradient(grad.clone()));
        }
        let mut stops = Vec::with_capacity(grad.stops.len());
        for stop in &grad.stops {
            stops.push(GradientStop {
                offset: stop.offset,
                color: with_opacity(&stop.color, opacity, &format!("{property} gradient stop"))?,
            });
        }
        return Ok(Paint::Gradient(GradientPaint {
            kind: grad.kind,
            angle: grad.angle,
            stops,
        }));
    }
    if value.to_ascii_lowercase().contains("url(") || value.to_ascii_lowercase().contains("url (") {
        return Err(fail(format!(
            "{property} contains an external or unsupported paint-server reference."
        )));
    }
    Ok(Paint::Solid(with_opacity(value, opacity, property)?))
}

fn resolve_blend_mode(style: &HashMap<String, String>, warnings: &mut Vec<String>) -> String {
    let mode = style
        .get("mix-blend-mode")
        .map(|s| s.as_str())
        .unwrap_or("normal");
    if mode == "plus-lighter" {
        return "add".to_string();
    }
    if !is_supported_blend_mode(mode) {
        push_warning(
            warnings,
            format!("Blend mode \"{mode}\" is not supported; normal blending is used."),
        );
        return "normal".to_string();
    }
    mode.to_string()
}

fn unsupported_stroke_and_text_style(
    style: &HashMap<String, String>,
    warnings: &mut Vec<String>,
    tag: &str,
) -> Result<(), GeomError> {
    if style.get("stroke-linecap").map(|s| s.as_str()) != Some("butt") {
        push_warning(
            warnings,
            format!("{tag} stroke line caps are not represented."),
        );
    }
    if style.get("stroke-linejoin").map(|s| s.as_str()) != Some("miter") {
        push_warning(warnings, format!("{tag} stroke joins are not represented."));
    }
    if style.get("stroke-miterlimit").map(|s| s.as_str()) != Some("4") {
        push_warning(
            warnings,
            format!("{tag} stroke miter limits are not represented."),
        );
    }
    if style.get("stroke-dasharray").map(|s| s.as_str()) != Some("none")
        || style.get("stroke-dashoffset").map(|s| s.as_str()) != Some("0")
    {
        push_warning(
            warnings,
            format!("{tag} dashed strokes are not represented."),
        );
    }
    let bm = style
        .get("mix-blend-mode")
        .map(|s| s.as_str())
        .unwrap_or("normal");
    if !is_supported_blend_mode(bm) {
        push_warning(
            warnings,
            format!("{tag} blend mode \"{bm}\" may not render the same."),
        );
    }
    if tag == "text" {
        let fs = style.get("font-size").map(|s| s.trim()).unwrap_or("16");
        if parse_length(Some(fs), 16.0, 0.0, "text font-size", false).is_err() {
            return Err(fail("Text font-size must use a numeric length."));
        }
        let db = style
            .get("dominant-baseline")
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_else(|| "auto".to_string());
        if !matches!(db.as_str(), "auto" | "alphabetic" | "baseline") {
            push_warning(
                warnings,
                "Text dominant-baseline variants may differ from SVG rendering.",
            );
        }
    }
    Ok(())
}

// --- Text & tspan parsing (svgText.js) ---

#[derive(Debug, Clone, PartialEq)]
struct ResolvedTextStyle {
    font_family: String,
    font_weight: f64,
    font_style: String,
    font_size: f64,
    fill: Paint,
    letter_spacing: f64,
    letter_spacing_pixels: f64,
}

fn svg_letter_spacing_pixels(value: Option<&str>, font_size: f64) -> Result<f64, GeomError> {
    let text = value.unwrap_or("").trim();
    if text.is_empty() || text.eq_ignore_ascii_case("normal") {
        return Ok(0.0);
    }
    let lower = text.to_ascii_lowercase();
    if let Some(num) = lower.strip_suffix("em") {
        return Ok(finite_number(num, "letter-spacing", -1_000_000.0, 1_000_000.0)? * font_size);
    }
    parse_length(Some(text), 0.0, 0.0, "letter-spacing", false)
}

fn letter_spacing_percent(pixels: f64, font_size: f64) -> f64 {
    let base = if font_size.is_finite() && font_size > 0.0 {
        font_size.max(0.1)
    } else {
        24.0
    };
    (pixels / base) * 100.0
}

fn parse_text_style(
    style: &HashMap<String, String>,
    viewport: (f64, f64),
    gradients: &HashMap<String, GradientPaint>,
    warnings: &mut Vec<String>,
    label: &str,
) -> Result<ResolvedTextStyle, GeomError> {
    let raw_fs = style.get("font-size").map(|s| s.trim()).unwrap_or("16");
    if raw_fs.ends_with('%') {
        return Err(fail(
            "Percentage font-size needs ancestor font metrics that this importer does not have.",
        ));
    }
    let font_size = parse_length(
        Some(raw_fs),
        16.0,
        viewport.1,
        &format!("{label} font-size"),
        true,
    )?;
    if font_size.is_nan() || font_size <= 0.0 || font_size > 10_000.0 {
        return Err(fail(format!(
            "{label} font-size must be from 0 to 10,000 pixels."
        )));
    }
    let ls_px =
        svg_letter_spacing_pixels(style.get("letter-spacing").map(|s| s.as_str()), font_size)?;
    let ls_pct = letter_spacing_percent(ls_px, font_size);
    if !ls_pct.is_finite() || ls_pct.abs() > LETTER_SPACING_LIMIT {
        return Err(fail(format!(
            "{label} letter-spacing exceeds the model limit."
        )));
    }
    let weight_raw = style
        .get("font-weight")
        .map(|s| s.as_str())
        .unwrap_or("400");
    let weight_val = match weight_raw {
        "normal" => "400",
        "bold" => "700",
        other => other,
    };
    let font_weight = finite_number(weight_val, &format!("{label} font-weight"), 1.0, 1000.0)?;
    let raw_family = style
        .get("font-family")
        .map(|s| s.as_str())
        .unwrap_or("Arial")
        .split(',')
        .next()
        .unwrap_or("Arial")
        .trim()
        .trim_matches(|c| c == '\'' || c == '"');
    if raw_family.to_ascii_lowercase().contains("url(") {
        return Err(fail(
            "SVG font URL references are unsupported; font files are never fetched during import.",
        ));
    }
    let font_family: String = if raw_family.is_empty() {
        "Arial".to_string()
    } else {
        raw_family.chars().take(256).collect()
    };
    let raw_style = style
        .get("font-style")
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|| "normal".to_string());
    let font_style = if raw_style == "oblique" {
        push_warning(
            warnings,
            format!("{label} oblique text is imported as italic."),
        );
        "italic".to_string()
    } else if raw_style == "normal" || raw_style == "italic" {
        raw_style
    } else {
        return Err(fail(format!(
            "{label} font-style must be normal, italic, or oblique."
        )));
    };
    let fill = gradient_paint(style, gradients, "fill", "fill-opacity")?;
    Ok(ResolvedTextStyle {
        font_family,
        font_weight,
        font_style,
        font_size,
        fill,
        letter_spacing: ls_pct,
        letter_spacing_pixels: ls_px,
    })
}

fn text_style_delta(style: &ResolvedTextStyle, base: &ResolvedTextStyle) -> TextStyleDelta {
    TextStyleDelta {
        font_family: if style.font_family != base.font_family {
            Some(style.font_family.clone())
        } else {
            None
        },
        font_weight: if style.font_weight != base.font_weight {
            Some(style.font_weight)
        } else {
            None
        },
        font_style: if style.font_style != base.font_style {
            Some(style.font_style.clone())
        } else {
            None
        },
        font_size: if style.font_size != base.font_size {
            Some(style.font_size)
        } else {
            None
        },
        fill: if style.fill != base.fill {
            Some(style.fill.clone())
        } else {
            None
        },
        letter_spacing: if style.letter_spacing != base.letter_spacing {
            Some(style.letter_spacing)
        } else {
            None
        },
    }
}

struct TextRun {
    start: usize,
    end: usize,
    text: String,
    style: ResolvedTextStyle,
}

fn inspect_tspan(node: Node<'_, '_>, warnings: &mut Vec<String>) {
    let mut positioned = false;
    let mut other_unsupported = false;
    for attr in node.attributes() {
        let name = attr.name().to_ascii_lowercase();
        if matches!(
            name.as_str(),
            "x" | "y" | "dx" | "dy" | "rotate" | "textlength" | "lengthadjust" | "baseline-shift"
        ) {
            positioned = true;
        } else if !matches!(
            name.as_str(),
            "id" | "class"
                | "style"
                | "font-family"
                | "font-size"
                | "font-weight"
                | "font-style"
                | "letter-spacing"
                | "fill"
                | "fill-opacity"
                | "color"
        ) && !name.starts_with("data-")
            && !name.starts_with("aria-")
            && name != "role"
        {
            other_unsupported = true;
        }
    }
    if positioned {
        push_warning(
            warnings,
            "Positioned <tspan> text is flattened to one text layer; character positions are not preserved.",
        );
    }
    if other_unsupported {
        push_warning(
            warnings,
            "Unsupported <tspan> styling is flattened to one text layer.",
        );
    }
}

fn collect_text_runs(
    node: Node<'_, '_>,
    inherited: &HashMap<String, String>,
    viewport: (f64, f64),
    gradients: &HashMap<String, GradientPaint>,
    warnings: &mut Vec<String>,
    offset: &mut usize,
    runs: &mut Vec<TextRun>,
) -> Result<(), GeomError> {
    for child in node.children() {
        if child.is_text() {
            let value = child.text().unwrap_or("");
            if value.is_empty() {
                continue;
            }
            let utf16_len = value.encode_utf16().count();
            let style = parse_text_style(inherited, viewport, gradients, warnings, "tspan")?;
            runs.push(TextRun {
                start: *offset,
                end: *offset + utf16_len,
                text: value.to_string(),
                style,
            });
            *offset += utf16_len;
        } else if child.is_element() {
            let tag = child.tag_name().name();
            if tag == "tspan" {
                inspect_tspan(child, warnings);
            } else if tag != "a" {
                push_warning(
                    warnings,
                    format!("Nested <{tag}> text is flattened to one text layer."),
                );
            }
            validate_attributes(child, warnings)?;
            let child_style = style_for(child, inherited, warnings);
            collect_text_runs(
                child,
                &child_style,
                viewport,
                gradients,
                warnings,
                offset,
                runs,
            )?;
        }
    }
    Ok(())
}

struct ParsedText {
    text: String,
    bounds: BoundingBox,
    font_size: f64,
    font_weight: f64,
    font_family: String,
    font_style: String,
    letter_spacing: f64,
    line_height: f64,
    text_align: TextAlign,
    text_style_ranges: Vec<TextStyleRange>,
}

fn parse_text(
    node: Node<'_, '_>,
    style: &HashMap<String, String>,
    viewport: (f64, f64),
    gradients: &HashMap<String, GradientPaint>,
    warnings: &mut Vec<String>,
) -> Result<Option<ParsedText>, GeomError> {
    let base = parse_text_style(style, viewport, gradients, warnings, "text")?;
    let mut runs = Vec::new();
    let mut offset = 0;
    collect_text_runs(
        node,
        style,
        viewport,
        gradients,
        warnings,
        &mut offset,
        &mut runs,
    )?;
    let text: String = runs.iter().map(|r| r.text.as_str()).collect();
    if text.len() > 2_000_000 {
        return Err(fail(
            "text content exceeds the model's 2 MB layer text limit.",
        ));
    }
    if text.is_empty() {
        return Ok(None);
    }

    let mut text_style_ranges: Vec<TextStyleRange> = Vec::new();
    for run in &runs {
        let delta = text_style_delta(&run.style, &base);
        if !delta.is_empty() {
            if let Some(last) = text_style_ranges.last_mut()
                && last.end == run.start
                && last.style == delta
            {
                last.end = run.end;
                continue;
            }
            text_style_ranges.push(TextStyleRange {
                start: run.start,
                end: run.end,
                style: delta,
            });
        }
    }

    if text.contains('\n') {
        push_warning(
            warnings,
            "Multiline SVG text uses kino line spacing and may need adjustment.",
        );
    }
    push_warning(
        warnings,
        "Text width uses an approximate font metric; font shaping and wrapping may differ from the source SVG.",
    );

    let x = parse_length(node.attribute("x"), 0.0, viewport.0, "text x", true)?;
    let baseline = parse_length(node.attribute("y"), 0.0, viewport.1, "text y", true)?;
    let mut width_acc = 0.0;
    for run in &runs {
        for ch in run.text.chars() {
            let factor = if ch.is_whitespace() {
                0.32
            } else if matches!(
                ch,
                'i' | 'l' | 'I' | '.' | ',' | '\'' | '!' | ':' | ';' | '|'
            ) {
                0.28
            } else if matches!(ch, 'M' | 'W' | '@' | '#' | '%' | '&') {
                0.82
            } else if ('\u{2e80}'..='\u{ffff}').contains(&ch) {
                1.0
            } else {
                0.56
            };
            width_acc += (run.style.font_size * factor + run.style.letter_spacing_pixels).max(0.0);
        }
    }
    let width = width_acc.max(1.0);

    let mut line_height = 1.2;
    if let Some(raw_lh) = style.get("line-height")
        && raw_lh != "normal"
    {
        if let Ok(parsed_lh) = raw_lh.trim().parse::<f64>() {
            if parsed_lh.is_finite() && parsed_lh > 0.0 && parsed_lh <= 100.0 {
                line_height = parsed_lh;
            } else {
                push_warning(
                    warnings,
                    "Text line-height units are not represented; standard spacing is used.",
                );
            }
        } else {
            push_warning(
                warnings,
                "Text line-height units are not represented; standard spacing is used.",
            );
        }
    }
    let max_fs = runs
        .iter()
        .map(|r| r.style.font_size)
        .fold(base.font_size, f64::max);
    let height = max_fs * line_height;
    let anchor = style
        .get("text-anchor")
        .map(|s| s.as_str())
        .unwrap_or("start");
    let text_align = match anchor {
        "middle" => TextAlign::Center,
        "end" => TextAlign::Right,
        "start" => TextAlign::Left,
        other => {
            push_warning(
                warnings,
                format!("Text anchor \"{other}\" is unsupported; start alignment is used."),
            );
            TextAlign::Left
        }
    };
    let left = match anchor {
        "middle" => x - width / 2.0,
        "end" => x - width,
        _ => x,
    };

    Ok(Some(ParsedText {
        text,
        bounds: BoundingBox::new(left, baseline - base.font_size, width, height),
        font_size: base.font_size,
        font_weight: base.font_weight,
        font_family: base.font_family,
        font_style: base.font_style,
        letter_spacing: base.letter_spacing,
        line_height,
        text_align,
        text_style_ranges,
    }))
}

// --- Tree inspection & geometry parsing (svgImport.js) ---

fn inspect_tree(root: Node<'_, '_>) -> Result<(), GeomError> {
    let mut count = 0usize;
    fn visit(node: Node<'_, '_>, depth: usize, count: &mut usize) -> Result<(), GeomError> {
        if !node.is_element() {
            return Ok(());
        }
        *count += 1;
        if *count > MAX_ELEMENTS {
            return Err(fail(format!(
                "the document contains more than {MAX_ELEMENTS} elements."
            )));
        }
        if depth > MAX_DEPTH {
            return Err(fail(format!(
                "the document is nested more than {MAX_DEPTH} levels."
            )));
        }
        let tag = node.tag_name().name();
        if let Some(ns) = node.tag_name().namespace()
            && ns != SVG_NS
        {
            return Err(fail("elements from non-SVG namespaces are unsupported."));
        }
        if is_blocked_tag(tag) {
            return Err(fail(format!(
                "<{tag}> elements are executable, linked, animated, or unsupported."
            )));
        }
        if is_effect_tag(tag) {
            return Err(fail(format!(
                "<{tag}> visual effects are not represented in the layer model."
            )));
        }
        for attr in node.attributes() {
            let lower = attr.name().to_ascii_lowercase();
            if lower.starts_with("on") {
                return Err(fail(format!(
                    "event attribute \"{}\" is not allowed.",
                    attr.name()
                )));
            }
            if lower == "href" || lower == "xlink:href" {
                return Err(fail(
                    "SVG href references are not imported; linked media and <use> references are refused.",
                ));
            }
        }
        if !is_supported_tag(tag) {
            return Err(fail(format!("<{tag}> elements are not supported.")));
        }
        for child in node.children() {
            if child.is_element() {
                visit(child, depth + 1, count)?;
            }
        }
        Ok(())
    }
    visit(root, 0, &mut count)
}

fn parse_view_box(value: Option<&str>) -> Result<Option<BoundingBox>, GeomError> {
    let Some(raw) = value else {
        return Ok(None);
    };
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let vals = parse_number_list(raw, "viewBox")?;
    if vals.len() != 4
        || vals[2] <= 0.0
        || vals[3] <= 0.0
        || vals[2] > 65_536.0
        || vals[3] > 65_536.0
    {
        return Err(fail(
            "viewBox must contain x, y, width, and height, with positive dimensions.",
        ));
    }
    Ok(Some(BoundingBox::new(vals[0], vals[1], vals[2], vals[3])))
}

fn root_dimensions(
    root: Node<'_, '_>,
    view_box: Option<BoundingBox>,
    warnings: &mut Vec<String>,
) -> Result<(f64, f64), GeomError> {
    let default_w = view_box.map(|v| v.width).unwrap_or(300.0);
    let default_h = view_box.map(|v| v.height).unwrap_or(150.0);
    let raw_w = root.attribute("width");
    let raw_h = root.attribute("height");

    let mut root_len = |raw: Option<&str>,
                        fallback: f64,
                        axis: f64,
                        label: &str|
     -> Result<f64, GeomError> {
        match raw {
            None => Ok(fallback),
            Some(s) if s.trim().ends_with('%') => {
                push_warning(
                    warnings,
                    format!(
                        "Root {label} is percentage-based; the viewBox or default viewport size is used."
                    ),
                );
                Ok(fallback)
            }
            Some(s) => parse_length(Some(s), fallback, axis, &format!("root {label}"), false),
        }
    };

    let mut width = root_len(raw_w, default_w, default_w, "width")?;
    let mut height = root_len(raw_h, default_h, default_h, "height")?;
    if width < 1.0 || height < 1.0 {
        return Err(fail("root width and height must be at least one pixel."));
    }
    if raw_w.is_none()
        && raw_h.is_some()
        && let Some(vb) = view_box
    {
        width = height * (vb.width / vb.height);
    }
    if raw_h.is_none()
        && raw_w.is_some()
        && let Some(vb) = view_box
    {
        height = width * (vb.height / vb.width);
    }
    if width > 65_536.0 || height > 65_536.0 {
        return Err(fail(
            "root width and height must fit within the 65,536-pixel project limit.",
        ));
    }
    Ok((width, height))
}

fn root_view_box_matrix(
    view_box: Option<BoundingBox>,
    width: f64,
    height: f64,
    root: Node<'_, '_>,
    root_transform: Affine2D,
) -> Result<Affine2D, GeomError> {
    let Some(vb) = view_box else {
        return Ok(root_transform);
    };
    let raw = root
        .attribute("preserveAspectRatio")
        .unwrap_or("xMidYMid meet");
    let parts: Vec<&str> = raw.split_whitespace().collect();
    if parts.is_empty() {
        return Err(fail(
            "preserveAspectRatio has an unsupported alignment value.",
        ));
    }
    let align = if parts[0] == "defer" {
        parts.get(1).copied().unwrap_or("")
    } else {
        parts[0]
    };
    let mode = if parts.last().copied() == Some("slice") {
        "slice"
    } else {
        "meet"
    };
    let valid_align = align == "none"
        || matches!(
            align,
            "xMinYMin"
                | "xMidYMin"
                | "xMaxYMin"
                | "xMinYMid"
                | "xMidYMid"
                | "xMaxYMid"
                | "xMinYMax"
                | "xMidYMax"
                | "xMaxYMax"
        );
    if !valid_align {
        return Err(fail(
            "preserveAspectRatio has an unsupported alignment value.",
        ));
    }
    let mut sx = width / vb.width;
    let mut sy = height / vb.height;
    let mut ox = 0.0;
    let mut oy = 0.0;
    if align != "none" {
        let uniform = if mode == "slice" {
            sx.max(sy)
        } else {
            sx.min(sy)
        };
        sx = uniform;
        sy = uniform;
        let free_x = width - vb.width * sx;
        let free_y = height - vb.height * sy;
        ox = if align.contains("xMid") {
            free_x / 2.0
        } else if align.contains("xMax") {
            free_x
        } else {
            0.0
        };
        oy = if align.contains("YMid") {
            free_y / 2.0
        } else if align.contains("YMax") {
            free_y
        } else {
            0.0
        };
    } else if parts.len() > 1 && parts[1] != "meet" && parts[1] != "slice" {
        return Err(fail("preserveAspectRatio has an unsupported mode."));
    }
    let view_map = Affine2D::translate(ox, oy)
        .multiply(Affine2D::scale(sx, sy))
        .multiply(Affine2D::translate(-vb.x, -vb.y));
    Ok(view_map.multiply(root_transform))
}

fn local_path(raw: &str) -> Result<(BoundingBox, String, f64, f64), GeomError> {
    let contours = parse_path(raw)
        .map_err(|e| fail(format!("path data is malformed or unsupported ({e}).")))?;
    let bounds = contour_bounds(&contours)
        .map_err(|e| fail(format!("path data is malformed or unsupported ({e}).")))?;
    if contours.is_empty() {
        return Err(fail("path data must contain a move command."));
    }
    let width = if bounds.width == 0.0 {
        1.0
    } else {
        bounds.width.max(0.001)
    };
    let height = if bounds.height == 0.0 {
        1.0
    } else {
        bounds.height.max(0.001)
    };
    let shifted: Vec<Contour> = contours
        .into_iter()
        .map(|c| Contour {
            start: [c.start[0] - bounds.x, c.start[1] - bounds.y],
            closed: c.closed,
            segments: c
                .segments
                .into_iter()
                .map(|s| CubicSegment {
                    c1: [s.c1[0] - bounds.x, s.c1[1] - bounds.y],
                    c2: [s.c2[0] - bounds.x, s.c2[1] - bounds.y],
                    end: [s.end[0] - bounds.x, s.end[1] - bounds.y],
                })
                .collect(),
        })
        .collect();
    let normalized = serialize_path(&shifted)
        .map_err(|e| fail(format!("path data is malformed or unsupported ({e}).")))?;
    Ok((bounds, normalized, width, height))
}

enum ParsedNode {
    Group {
        name: String,
        transform: Affine2D,
        content_bounds: BoundingBox,
        extent: BoundingBox,
        children: Vec<ParsedNode>,
        opacity: f64,
        fill: Paint,
        stroke: Paint,
        stroke_width: f64,
        blend_mode: String,
        displayed: bool,
    },
    Shape {
        name: String,
        kind: ImportedSvgKind,
        transform: Affine2D,
        bounds: BoundingBox,
        extent: BoundingBox,
        width: f64,
        height: f64,
        opacity: f64,
        visible: bool,
        blend_mode: String,
        fill: Paint,
        fill_enabled: bool,
        stroke: Paint,
        stroke_width: f64,
        displayed: bool,
    },
}

impl ParsedNode {
    fn extent(&self) -> BoundingBox {
        match self {
            ParsedNode::Group { extent, .. } => *extent,
            ParsedNode::Shape { extent, .. } => *extent,
        }
    }
}

fn parse_element(
    node: Node<'_, '_>,
    inherited: &HashMap<String, String>,
    gradients: &HashMap<String, GradientPaint>,
    warnings: &mut Vec<String>,
    viewport: (f64, f64),
    parent_displayed: bool,
    depth: usize,
) -> Result<Option<ParsedNode>, GeomError> {
    if depth > MAX_DEPTH {
        return Err(fail(format!(
            "the document is nested more than {MAX_DEPTH} levels."
        )));
    }
    let tag = node.tag_name().name();
    if is_non_rendered_tag(tag) {
        return Ok(None);
    }
    let style = style_for(node, inherited, warnings);
    let displayed = parent_displayed && style.get("display").map(|s| s.as_str()) != Some("none");
    validate_attributes(node, warnings)?;

    if tag == "svg" {
        return Err(fail("Nested <svg> viewports are unsupported."));
    }

    if tag == "g" || tag == "a" {
        if tag == "a" {
            push_warning(
                warnings,
                "SVG anchor behavior is dropped; the enclosed drawing remains editable.",
            );
        }
        let mut children = Vec::new();
        for child in node.children().filter(|c| c.is_element()) {
            if let Some(parsed) = parse_element(
                child,
                &style,
                gradients,
                warnings,
                viewport,
                displayed,
                depth + 1,
            )? {
                children.push(parsed);
            }
        }
        if children.is_empty() {
            push_warning(warnings, "An empty SVG group was skipped.");
            return Ok(None);
        }
        let child_extents: Vec<BoundingBox> = children.iter().map(ParsedNode::extent).collect();
        let content_bounds = BoundingBox::union_all(&child_extents).unwrap_or(BoundingBox::ZERO);
        let transform = parse_svg_transform(node.attribute("transform"))?;
        let extent = content_bounds.transform(transform);
        let name: String = node
            .attribute("id")
            .filter(|s| !s.is_empty())
            .unwrap_or("Group")
            .chars()
            .take(256)
            .collect();
        let opacity = parse_opacity(&style, "opacity")?;
        let fill = gradient_paint(&style, gradients, "fill", "fill-opacity")?;
        let stroke = gradient_paint(&style, gradients, "stroke", "stroke-opacity")?;
        let diag = viewport.0.hypot(viewport.1) / std::f64::consts::SQRT_2;
        let stroke_width = parse_length(
            style.get("stroke-width").map(|s| s.as_str()),
            1.0,
            diag,
            "group stroke-width",
            true,
        )?;
        if !(0.0..=10_000.0).contains(&stroke_width) {
            return Err(fail("group stroke-width must be from 0 to 10,000."));
        }
        unsupported_stroke_and_text_style(&style, warnings, "group")?;
        let blend_mode = resolve_blend_mode(&style, warnings);
        return Ok(Some(ParsedNode::Group {
            name,
            transform,
            content_bounds,
            extent,
            children,
            opacity,
            fill,
            stroke,
            stroke_width,
            blend_mode,
            displayed,
        }));
    }

    let diag = viewport.0.hypot(viewport.1) / std::f64::consts::SQRT_2;
    let (kind, bounds, width, height) = match tag {
        "rect" => {
            let x = parse_length(node.attribute("x"), 0.0, viewport.0, "rect x", true)?;
            let y = parse_length(node.attribute("y"), 0.0, viewport.1, "rect y", true)?;
            let w = parse_length(node.attribute("width"), 0.0, viewport.0, "rect width", true)?;
            let h = parse_length(
                node.attribute("height"),
                0.0,
                viewport.1,
                "rect height",
                true,
            )?;
            if w < 0.0 || h < 0.0 {
                return Err(fail("rect width and height cannot be negative."));
            }
            if w == 0.0 || h == 0.0 {
                return Ok(None);
            }
            let rx_raw = node.attribute("rx");
            let ry_raw = node.attribute("ry");
            let rx = parse_length(rx_raw.or(ry_raw), 0.0, viewport.0, "rect rx", true)?;
            let ry = parse_length(ry_raw.or(rx_raw), 0.0, viewport.1, "rect ry", true)?;
            if (rx - ry).abs() > 1e-6 {
                push_warning(
                    warnings,
                    "Rounded rectangles with different x/y radii use the x radius.",
                );
            }
            let radius = rx.min(w / 2.0).min(h / 2.0);
            (
                ImportedSvgKind::Rectangle { radius },
                BoundingBox::new(x, y, w, h),
                w,
                h,
            )
        }
        "circle" | "ellipse" => {
            let cx = parse_length(
                node.attribute("cx"),
                0.0,
                viewport.0,
                &format!("{tag} cx"),
                true,
            )?;
            let cy = parse_length(
                node.attribute("cy"),
                0.0,
                viewport.1,
                &format!("{tag} cy"),
                true,
            )?;
            let (rx, ry) = if tag == "circle" {
                let r = parse_length(node.attribute("r"), 0.0, diag, "circle r", true)?;
                (r, r)
            } else {
                let rx = parse_length(node.attribute("rx"), 0.0, viewport.0, "ellipse rx", true)?;
                let ry = parse_length(node.attribute("ry"), 0.0, viewport.1, "ellipse ry", true)?;
                (rx, ry)
            };
            if rx < 0.0 || ry < 0.0 {
                return Err(fail(format!("{tag} radii cannot be negative.")));
            }
            if rx == 0.0 || ry == 0.0 {
                return Ok(None);
            }
            let b = BoundingBox::new(cx - rx, cy - ry, rx * 2.0, ry * 2.0);
            (ImportedSvgKind::Ellipse, b, b.width, b.height)
        }
        "line" => {
            let x1 = parse_length(node.attribute("x1"), 0.0, viewport.0, "line x1", true)?;
            let y1 = parse_length(node.attribute("y1"), 0.0, viewport.1, "line y1", true)?;
            let x2 = parse_length(node.attribute("x2"), 0.0, viewport.0, "line x2", true)?;
            let y2 = parse_length(node.attribute("y2"), 0.0, viewport.1, "line y2", true)?;
            let b = BoundingBox::new(x1.min(x2), y1.min(y2), (x2 - x1).abs(), (y2 - y1).abs());
            let w = b.width.max(1.0);
            let h = b.height.max(1.0);
            let d = format!("M {} {} L {} {}", x1 - b.x, y1 - b.y, x2 - b.x, y2 - b.y);
            let fill_rule = style
                .get("fill-rule")
                .cloned()
                .unwrap_or_else(|| "nonzero".to_string());
            (
                ImportedSvgKind::Path {
                    path: d,
                    fill_rule,
                    path_bounds: BoundingBox::new(0.0, 0.0, w, h),
                },
                b,
                w,
                h,
            )
        }
        "polygon" | "polyline" => {
            let nums = parse_number_list(node.attribute("points").unwrap_or(""), "points")?;
            if nums.len() < 4 || nums.len() % 2 != 0 {
                return Err(fail(
                    "polygon/polyline points must contain at least two coordinate pairs.",
                ));
            }
            let mut pts = Vec::with_capacity(nums.len() / 2);
            for pair in nums.as_chunks::<2>().0 {
                pts.push(Point::new(pair[0], pair[1]));
            }
            let b = BoundingBox::from_points(&pts).unwrap_or(BoundingBox::ZERO);
            let w = b.width.max(1.0);
            let h = b.height.max(1.0);
            let mut cmds = Vec::with_capacity(pts.len() + 1);
            for (idx, pt) in pts.iter().enumerate() {
                cmds.push(format!(
                    "{} {} {}",
                    if idx == 0 { "M" } else { "L" },
                    pt.x - b.x,
                    pt.y - b.y
                ));
            }
            if tag == "polygon" {
                cmds.push("Z".to_string());
            }
            let fill_rule = style
                .get("fill-rule")
                .cloned()
                .unwrap_or_else(|| "nonzero".to_string());
            (
                ImportedSvgKind::Path {
                    path: cmds.join(" "),
                    fill_rule,
                    path_bounds: BoundingBox::new(0.0, 0.0, w, h),
                },
                b,
                w,
                h,
            )
        }
        "path" => {
            let d = node.attribute("d").unwrap_or("");
            if d.len() > 2_000_000 {
                return Err(fail("path data exceeds the model's 2 MB layer text limit."));
            }
            let (b, normalized, w, h) = local_path(d)?;
            if d.contains('A') || d.contains('a') {
                push_warning(
                    warnings,
                    "SVG elliptical arcs are converted to cubic curves and may differ slightly from the source.",
                );
            }
            let fill_rule = style
                .get("fill-rule")
                .cloned()
                .unwrap_or_else(|| "nonzero".to_string());
            (
                ImportedSvgKind::Path {
                    path: normalized,
                    fill_rule,
                    path_bounds: BoundingBox::new(0.0, 0.0, w, h),
                },
                b,
                w,
                h,
            )
        }
        "text" => {
            let Some(parsed) = parse_text(node, &style, viewport, gradients, warnings)? else {
                return Ok(None);
            };
            let b = parsed.bounds;
            (
                ImportedSvgKind::Text {
                    text: parsed.text,
                    font_size: parsed.font_size,
                    font_weight: parsed.font_weight,
                    font_family: parsed.font_family,
                    font_style: parsed.font_style,
                    letter_spacing: parsed.letter_spacing,
                    line_height: parsed.line_height,
                    text_align: parsed.text_align,
                    text_style_ranges: parsed.text_style_ranges,
                },
                b,
                b.width,
                b.height,
            )
        }
        _ => return Ok(None),
    };

    unsupported_stroke_and_text_style(&style, warnings, tag)?;
    let range_restores_fill = match &kind {
        ImportedSvgKind::Text {
            text_style_ranges, ..
        } => text_style_ranges.iter().any(|r| r.style.fill.is_some()),
        _ => false,
    };
    let fill_is_none = style
        .get("fill")
        .map(|s| s.trim().eq_ignore_ascii_case("none"))
        .unwrap_or(false);
    let no_fill = tag == "line" || (fill_is_none && !range_restores_fill);
    let fill = if no_fill {
        Paint::Solid("#000000".to_string())
    } else {
        gradient_paint(&style, gradients, "fill", "fill-opacity")?
    };
    let no_stroke = style
        .get("stroke")
        .map(|s| s.trim().eq_ignore_ascii_case("none"))
        .unwrap_or(true);
    let stroke = if no_stroke {
        Paint::Solid("#000000".to_string())
    } else {
        gradient_paint(&style, gradients, "stroke", "stroke-opacity")?
    };
    let stroke_width = if no_stroke {
        0.0
    } else {
        parse_length(
            style.get("stroke-width").map(|s| s.as_str()),
            1.0,
            diag,
            &format!("{tag} stroke-width"),
            true,
        )?
    };
    if !(0.0..=10_000.0).contains(&stroke_width) {
        return Err(fail(format!(
            "{tag} stroke-width must be from 0 to 10,000."
        )));
    }
    let opacity = parse_opacity(&style, "opacity")?;
    let vis = style
        .get("visibility")
        .map(|s| s.as_str())
        .unwrap_or("visible");
    let visible = vis != "hidden" && vis != "collapse";
    let blend_mode = resolve_blend_mode(&style, warnings);
    let transform = parse_svg_transform(node.attribute("transform"))?;
    let extent = bounds.transform(transform);
    let name: String = node
        .attribute("id")
        .filter(|s| !s.is_empty())
        .unwrap_or(tag)
        .chars()
        .take(256)
        .collect();

    Ok(Some(ParsedNode::Shape {
        name,
        kind,
        transform,
        bounds,
        extent,
        width,
        height,
        opacity,
        visible,
        blend_mode,
        fill,
        fill_enabled: !no_fill,
        stroke,
        stroke_width,
        displayed,
    }))
}

fn flatten_nodes(
    nodes: Vec<ParsedNode>,
    parent_id: Option<&str>,
    parent_bounds: BoundingBox,
    prefix: Affine2D,
    output: &mut Vec<ImportedSvgItem>,
    next_id: &mut usize,
) -> Result<(), GeomError> {
    let parent_offset = Affine2D::translate(-parent_bounds.x, -parent_bounds.y);
    for node in nodes {
        match node {
            ParsedNode::Group {
                name,
                transform,
                content_bounds,
                children,
                opacity,
                fill,
                stroke,
                stroke_width,
                blend_mode,
                displayed,
                ..
            } => {
                if !displayed {
                    continue;
                }
                if output.len() >= MAX_IMPORTED_ITEMS {
                    return Err(fail(format!(
                        "the SVG contains more than {MAX_IMPORTED_ITEMS} layers."
                    )));
                }
                let width = content_bounds.width.max(0.001);
                let height = content_bounds.height.max(0.001);
                if width > 65_536.0 || height > 65_536.0 {
                    return Err(fail(
                        "an imported layer exceeds the 65,536-pixel project limit.",
                    ));
                }
                let matrix = parent_offset
                    .multiply(prefix)
                    .multiply(transform)
                    .multiply(Affine2D::translate(content_bounds.x, content_bounds.y));
                let props = checked_layer_transform(matrix, width, height)?;
                *next_id += 1;
                let id = format!("svg-{}", *next_id);
                output.push(ImportedSvgItem {
                    id: id.clone(),
                    parent_id: parent_id.map(str::to_string),
                    name,
                    kind: ImportedSvgKind::Group,
                    x: props.x,
                    y: props.y,
                    width,
                    height,
                    rotation: props.rotation,
                    scale_x: props.scale_x,
                    scale_y: props.scale_y,
                    skew_x: props.skew_x,
                    opacity,
                    visible: true,
                    blend_mode,
                    fill,
                    fill_enabled: false,
                    stroke,
                    stroke_width,
                });
                flatten_nodes(
                    children,
                    Some(&id),
                    content_bounds,
                    Affine2D::IDENTITY,
                    output,
                    next_id,
                )?;
            }
            ParsedNode::Shape {
                name,
                kind,
                transform,
                bounds,
                width: raw_w,
                height: raw_h,
                opacity,
                visible,
                blend_mode,
                fill,
                fill_enabled,
                stroke,
                stroke_width,
                displayed,
                ..
            } => {
                if !displayed {
                    continue;
                }
                if output.len() >= MAX_IMPORTED_ITEMS {
                    return Err(fail(format!(
                        "the SVG contains more than {MAX_IMPORTED_ITEMS} layers."
                    )));
                }
                let width = raw_w.max(0.001);
                let height = raw_h.max(0.001);
                if width > 65_536.0 || height > 65_536.0 {
                    return Err(fail(
                        "an imported layer exceeds the 65,536-pixel project limit.",
                    ));
                }
                let matrix = parent_offset
                    .multiply(prefix)
                    .multiply(transform)
                    .multiply(Affine2D::translate(bounds.x, bounds.y));
                let props = checked_layer_transform(matrix, width, height)?;
                *next_id += 1;
                output.push(ImportedSvgItem {
                    id: format!("svg-{}", *next_id),
                    parent_id: parent_id.map(str::to_string),
                    name,
                    kind,
                    x: props.x,
                    y: props.y,
                    width,
                    height,
                    rotation: props.rotation,
                    scale_x: props.scale_x,
                    scale_y: props.scale_y,
                    skew_x: props.skew_x,
                    opacity,
                    visible,
                    blend_mode,
                    fill,
                    fill_enabled,
                    stroke,
                    stroke_width,
                });
            }
        }
    }
    Ok(())
}

fn checked_layer_transform(
    matrix: Affine2D,
    width: f64,
    height: f64,
) -> Result<crate::matrix::DecomposedTransform, GeomError> {
    let props = transform_properties(matrix, width, height, None)
        .map_err(|_| fail("zero-scale or singular transforms cannot be imported."))?;
    if !props.x.is_finite()
        || !props.y.is_finite()
        || props.x.abs() > 1_000_000.0
        || props.y.abs() > 1_000_000.0
        || props.rotation.abs() > 360_000.0
        || props.scale_x.abs() > 1_000.0
        || props.scale_y.abs() > 1_000.0
        || props.skew_x.abs() >= 89.999
    {
        return Err(fail(
            "a transformed layer is outside the supported project limits.",
        ));
    }
    Ok(props)
}

fn contains_doctype_or_entity(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;
    while let Some(pos) = lower[i..].find("<!") {
        let mut cur = i + pos + 2;
        while cur < bytes.len() && bytes[cur].is_ascii_whitespace() {
            cur += 1;
        }
        let rest = &lower[cur..];
        if rest.starts_with("doctype") || rest.starts_with("entity") {
            let after_kw = if rest.starts_with("doctype") {
                rest.get(7..8)
            } else {
                rest.get(6..7)
            };
            if after_kw
                .map(|c| !c.as_bytes()[0].is_ascii_alphanumeric())
                .unwrap_or(true)
            {
                return true;
            }
        }
        i = i + pos + 2;
    }
    false
}

/// Safely imports a conservative, editable subset of SVG into an `ImportedSvgDocument`.
pub fn import_svg(
    source: &str,
    options: &SvgImportOptions,
) -> Result<ImportedSvgDocument, GeomError> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(fail(format!(
            "source exceeds {} MB.",
            MAX_SOURCE_BYTES / (1024 * 1024)
        )));
    }
    if contains_doctype_or_entity(source) {
        return Err(fail("DOCTYPE and entity declarations are not allowed."));
    }
    let doc = Document::parse_with_options(
        source,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: u32::MAX,
            ..ParsingOptions::default()
        },
    )
    .map_err(|_| fail("XML is malformed or could not be parsed."))?;

    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        return Err(fail("the document root must be <svg>."));
    }
    if let Some(ns) = root.tag_name().namespace()
        && ns != SVG_NS
    {
        return Err(fail("the root element must use the SVG namespace."));
    }

    inspect_tree(root)?;

    let mut warnings = Vec::new();
    let view_box = parse_view_box(root.attribute("viewBox"))?;
    let (width, height) = root_dimensions(root, view_box, &mut warnings)?;
    let viewport = (
        view_box.map(|v| v.width).unwrap_or(width),
        view_box.map(|v| v.height).unwrap_or(height),
    );
    let empty_inherited = HashMap::new();
    let root_style = style_for(root, &empty_inherited, &mut warnings);
    validate_attributes(root, &mut warnings)?;
    let gradients = collect_gradients(root, &mut warnings)?;
    let root_transform = parse_svg_transform(root.attribute("transform"))?;
    let root_matrix = root_view_box_matrix(view_box, width, height, root, root_transform)?;
    let root_opacity = parse_opacity(&root_style, "opacity")?;
    if root_opacity != 1.0 {
        push_warning(
            &mut warnings,
            "Root SVG opacity is applied to top-level layers; overlapping content may blend differently.",
        );
    }

    let displayed = root_style.get("display").map(|s| s.as_str()) != Some("none");
    let mut nodes = Vec::new();
    for child in root.children().filter(|c| c.is_element()) {
        if let Some(parsed) = parse_element(
            child,
            &root_style,
            &gradients,
            &mut warnings,
            viewport,
            displayed,
            1,
        )? {
            nodes.push(parsed);
        }
    }

    let mut items = Vec::new();
    let mut next_id = 0usize;
    flatten_nodes(
        nodes,
        None,
        BoundingBox::ZERO,
        root_matrix,
        &mut items,
        &mut next_id,
    )?;
    if items.is_empty() {
        return Err(fail("the SVG contains no supported visible vector shapes."));
    }
    if items.len() > MAX_IMPORTED_ITEMS {
        return Err(fail(format!(
            "the SVG contains more than {MAX_IMPORTED_ITEMS} layers."
        )));
    }
    if root_style.get("opacity").map(|s| s.as_str()) != Some("1") {
        for item in items.iter_mut().filter(|it| it.parent_id.is_none()) {
            item.opacity *= root_opacity;
        }
    }

    if let Some(ref name) = options.name
        && !name.is_empty()
    {
        let root_indices: Vec<usize> = items
            .iter()
            .enumerate()
            .filter(|(_, it)| it.parent_id.is_none())
            .map(|(i, _)| i)
            .collect();
        if options.explicit_name {
            for (order, idx) in root_indices.into_iter().enumerate() {
                let label = if order == 0 {
                    name.clone()
                } else {
                    format!("{name} {}", order + 1)
                };
                items[idx].name = label.chars().take(256).collect();
            }
        } else if root.attribute("id").is_none() && root_indices.len() == 1 {
            let first = &mut items[root_indices[0]];
            if matches!(
                first.name.as_str(),
                "Group"
                    | "rect"
                    | "circle"
                    | "ellipse"
                    | "line"
                    | "polygon"
                    | "polyline"
                    | "path"
                    | "text"
                    | "a"
            ) {
                first.name = name.chars().take(256).collect();
            }
        }
    }

    Ok(ImportedSvgDocument {
        width,
        height,
        items,
        warnings,
    })
}

/// Moves top-level imported SVG items by `(dx, dy)` while leaving child items relative to their group.
pub fn move_root_items(items: &mut [ImportedSvgItem], dx: f64, dy: f64) {
    if dx == 0.0 && dy == 0.0 {
        return;
    }
    for item in items.iter_mut() {
        if item.parent_id.is_none() {
            item.x += dx;
            item.y += dy;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_shapes_groups_gradients_and_tspan_text() {
        let svg = r##"
        <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 100" width="200" height="100">
          <defs>
            <linearGradient id="g1" x1="0%" y1="0%" x2="100%" y2="0%">
              <stop offset="0%" stop-color="#ff0000"/>
              <stop offset="100%" stop-color="#0000ff"/>
            </linearGradient>
          </defs>
          <g id="card" transform="translate(10, 20)" fill="url(#g1)">
            <rect id="bg" x="0" y="0" width="80" height="40" rx="6"/>
            <circle cx="50" cy="20" r="10" fill="#00ff00" fill-opacity="0.5"/>
          </g>
          <text x="100" y="60" font-size="24" text-anchor="middle" fill="#ffffff">Hello <tspan font-weight="bold" fill="#ff0000">World</tspan></text>
        </svg>
        "##;

        let doc = import_svg(svg, &SvgImportOptions::default()).unwrap();
        assert_eq!(doc.width, 200.0);
        assert_eq!(doc.height, 100.0);
        assert_eq!(doc.items.len(), 4);
        assert!(matches!(doc.items[0].kind, ImportedSvgKind::Group));
        assert_eq!(doc.items[0].name, "card");
        assert!(matches!(
            doc.items[1].kind,
            ImportedSvgKind::Rectangle { radius } if (radius - 6.0).abs() < 1e-6
        ));
        assert!(matches!(doc.items[1].fill, Paint::Gradient(_)));
        assert_eq!(doc.items[2].fill, Paint::Solid("#00ff0080".to_string()));
        match &doc.items[3].kind {
            ImportedSvgKind::Text {
                text,
                text_align,
                text_style_ranges,
                ..
            } => {
                assert_eq!(text, "Hello World");
                assert_eq!(*text_align, TextAlign::Center);
                assert_eq!(text_style_ranges.len(), 1);
                assert_eq!(text_style_ranges[0].start, 6);
                assert_eq!(text_style_ranges[0].end, 11);
                assert_eq!(text_style_ranges[0].style.font_weight, Some(700.0));
            }
            other => panic!("expected text, got {other:?}"),
        }
    }

    #[test]
    fn blocks_unsafe_tags_events_and_doctype() {
        let blocked_cases = [
            r#"<!DOCTYPE svg><svg><rect width="10" height="10"/></svg>"#,
            r#"<svg><script>alert(1)</script><rect width="10" height="10"/></svg>"#,
            r#"<svg><foreignObject><div/></foreignObject><rect width="10" height="10"/></svg>"#,
            r##"<svg><use href="#a"/><rect width="10" height="10"/></svg>"##,
            r#"<svg><image href="x.png"/><rect width="10" height="10"/></svg>"#,
            r#"<svg><style>rect{fill:red}</style><rect width="10" height="10"/></svg>"#,
            r#"<svg><rect width="10" height="10"><animate attributeName="x" to="5"/></rect></svg>"#,
            r#"<svg><rect width="10" height="10" onclick="alert(1)"/></svg>"#,
        ];
        for svg in blocked_cases {
            assert!(
                import_svg(svg, &SvgImportOptions::default()).is_err(),
                "should reject: {svg}"
            );
        }
    }
}
