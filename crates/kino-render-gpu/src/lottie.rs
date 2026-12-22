//! Pure-Rust Lottie (Bodymovin 5.12) JSON serializer supporting:
//! - Shapes (rectangle, ellipse/arc/donut, star, SVG vector paths, trim paths, dashes)
//! - Fills & strokes (solid + linear/radial gradients with multi-stop resampling & track switching)
//! - Native Drop Shadow (`ty: 25`) & Gaussian Blur (`ty: 29`) effects + effect bounds
//! - Vector mattes (`tt`/`td`), group clipping masks, and reveal masks
//! - Outlined text via `kino-text` glyph contours
//! - Embedded RGBA PNG assets (`data:image/png;base64,...`) with DPI sizing & deduplication
//! - Visibility hold keyframes and conservative composition bounds

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use kino_anim::{RenderNode, RenderNodeKind, RenderTreeOptions, build_render_tree};
use kino_geom::bounds::BoundingBox;
use kino_geom::matrix::Affine2D;
use kino_geom::paint::{
    GradientKind, GradientPaint, GradientStop as GeomGradientStop, gradient_coordinates,
    parse_css_color, resample_gradient, shadow_alpha, union_offsets,
};
use kino_geom::path::{Contour, parse_path, path_bounds};
use kino_geom::shapes::{
    EllipseSpec, RectangleSpec, StarSpec, ellipse_contours, rectangle_contours,
    resolved_corner_radii, star_contours,
};
use kino_schema::{
    Document, FillRule, GradientType, LayerType, MaskMode, Paint, Shadow, StrokeAlign,
};
use kino_text::{FontRegistry, OutlineContour};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::RenderError;
use crate::ffmpeg_pipe::RgbaFrameBuffer;

/// Lottie image asset DPI scaling mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LottieImageDpi {
    #[serde(rename = "1x")]
    X1,
    #[serde(rename = "2x")]
    X2,
    #[default]
    #[serde(rename = "3x")]
    X3,
    Original,
}

impl LottieImageDpi {
    pub fn factor(self) -> Option<f64> {
        match self {
            Self::X1 => Some(1.0),
            Self::X2 => Some(2.0),
            Self::X3 => Some(3.0),
            Self::Original => None,
        }
    }
}

/// Options for pure-Rust Lottie serialization.
#[derive(Clone)]
pub struct LottieExportOptions<'a> {
    pub fps: f64,
    pub duration: Option<f64>,
    pub image_dpi: LottieImageDpi,
    /// Optional font registry used to outline text layers as exact Lottie vector shapes.
    pub fonts: Option<&'a FontRegistry>,
    /// Pre-decoded RGBA image assets keyed by layer `src` (embedded as inline PNG data URIs).
    pub embedded_images: HashMap<String, RgbaFrameBuffer>,
    /// Allow unsupported layers (like audio/video) to be omitted with warnings instead of failing.
    pub omit_unsupported_media: bool,
}

impl<'a> Default for LottieExportOptions<'a> {
    fn default() -> Self {
        Self {
            fps: 60.0,
            duration: None,
            image_dpi: LottieImageDpi::X3,
            fonts: None,
            embedded_images: HashMap::new(),
            omit_unsupported_media: true,
        }
    }
}

/// Structured warning emitted during Lottie serialization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LottieWarning {
    pub code: String,
    pub message: String,
}

/// Serialized Lottie animation artifact.
#[derive(Debug, Clone)]
pub struct LottieExportResult {
    pub animation: Value,
    pub json: String,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub frame_count: usize,
    pub warnings: Vec<LottieWarning>,
}

/// Conservative axis-aligned bounds of a Lottie composition across sampled frames.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CompositionBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[inline]
fn finite(v: f64, fallback: f64) -> f64 {
    if v.is_finite() { v } else { fallback }
}

fn round6(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    let r = (v * 1_000_000.0).round() / 1_000_000.0;
    if r.abs() < 1e-9 { 0.0 } else { r }
}

// ============================================================================
// Keyframe Properties & Hold Keyframes
// ============================================================================

/// Compress a per-frame 1D scalar series into a static or keyframed Lottie property.
pub fn property_1d(values: &[f64]) -> Value {
    if values.is_empty() {
        return json!({ "a": 0, "k": 0.0 });
    }
    let first = finite(values[0], 0.0);
    if values
        .iter()
        .all(|&v| (finite(v, 0.0) - first).abs() < 1e-7)
    {
        return json!({ "a": 0, "k": round6(first) });
    }
    let mut keyframes = Vec::with_capacity(values.len());
    for (i, &val) in values.iter().enumerate() {
        let s = round6(finite(val, 0.0));
        if let Some(&next) = values.get(i + 1) {
            keyframes.push(json!({
                "t": i,
                "s": [s],
                "e": [round6(finite(next, 0.0))],
                "i": { "x": [1], "y": [1] },
                "o": { "x": [0], "y": [0] },
            }));
        } else {
            keyframes.push(json!({ "t": i, "s": [s], "h": 1 }));
        }
    }
    json!({ "a": 1, "k": keyframes })
}

/// Compress a per-frame N-dimensional vector series into a static or keyframed Lottie property.
pub fn property_nd(values: &[Vec<f64>]) -> Value {
    if values.is_empty() {
        return json!({ "a": 0, "k": [] });
    }
    let first = &values[0];
    let same = values.iter().all(|v| {
        v.len() == first.len()
            && v.iter()
                .zip(first.iter())
                .all(|(&a, &b)| (finite(a, 0.0) - finite(b, 0.0)).abs() < 1e-7)
    });
    if same {
        let arr: Vec<f64> = first.iter().map(|&v| round6(finite(v, 0.0))).collect();
        return json!({ "a": 0, "k": arr });
    }
    let mut keyframes = Vec::with_capacity(values.len());
    for (i, val) in values.iter().enumerate() {
        let s: Vec<f64> = val.iter().map(|&v| round6(finite(v, 0.0))).collect();
        if let Some(next) = values.get(i + 1) {
            let e: Vec<f64> = next.iter().map(|&v| round6(finite(v, 0.0))).collect();
            keyframes.push(json!({
                "t": i,
                "s": s,
                "e": e,
                "i": { "x": 1, "y": 1 },
                "o": { "x": 0, "y": 0 },
            }));
        } else {
            keyframes.push(json!({ "t": i, "s": s, "h": 1 }));
        }
    }
    json!({ "a": 1, "k": keyframes })
}

/// Convert keyframes at `frames` into Lottie hold keyframes (`h: 1`, stripping `e`, `i`, `o`).
pub fn hold_keyframes_at(mut prop: Value, frames: &HashSet<usize>) -> Value {
    if frames.is_empty() || prop.get("a").and_then(Value::as_u64) != Some(1) {
        return prop;
    }
    if let Some(arr) = prop.get_mut("k").and_then(Value::as_array_mut) {
        for kf in arr {
            if let Some(t) = kf.get("t").and_then(Value::as_u64)
                && frames.contains(&(t as usize))
                && let Some(obj) = kf.as_object_mut()
            {
                obj.remove("e");
                obj.remove("i");
                obj.remove("o");
                obj.insert("h".to_string(), json!(1));
            }
        }
    }
    prop
}

/// Indices after which layer visibility switches on or off.
pub fn visibility_switch_frames(visible: &[bool]) -> HashSet<usize> {
    let mut switches = HashSet::new();
    for i in 0..visible.len().saturating_sub(1) {
        if visible[i] != visible[i + 1] {
            switches.insert(i);
        }
    }
    switches
}

// ============================================================================
// Transform Decomposition
// ============================================================================

#[derive(Debug, Clone)]
struct DecomposedLottieTransform {
    a: [f64; 3],
    p: [f64; 3],
    s: [f64; 3],
    r: f64,
    sk: f64,
}

fn decompose_matrix(
    m: &Affine2D,
    anchor: [f64; 2],
    label: &str,
) -> Result<DecomposedLottieTransform, RenderError> {
    let [a, b, c, d, e, f] = m.0;
    let sx = a.hypot(b);
    let det = a * d - b * c;
    let sy = if sx > 1e-12 { det / sx } else { c.hypot(d) };
    let dot = a * c + b * d;
    if det.abs() < 1e-12 && dot.abs() > 1e-8 {
        return Err(RenderError::Render(format!(
            "{label} has a collapsed, sheared transform that Lottie cannot preserve."
        )));
    }
    let rotation = if sx > 1e-12 {
        b.atan2(a)
    } else {
        (-c).atan2(d)
    } * 180.0
        / std::f64::consts::PI;
    let skew = if det.abs() > 1e-12 {
        -(dot / det).atan() * 180.0 / std::f64::consts::PI
    } else {
        0.0
    };
    Ok(DecomposedLottieTransform {
        p: [
            e + a * anchor[0] + c * anchor[1],
            f + b * anchor[0] + d * anchor[1],
            0.0,
        ],
        a: [anchor[0], anchor[1], 0.0],
        s: [sx * 100.0, sy * 100.0, 100.0],
        r: rotation,
        sk: skew,
    })
}

fn static_transform(x: f64, y: f64) -> Value {
    json!({
        "a": { "a": 0, "k": [0, 0, 0] },
        "p": { "a": 0, "k": [round6(x), round6(y), 0] },
        "s": { "a": 0, "k": [100, 100, 100] },
        "r": { "a": 0, "k": 0 },
        "o": { "a": 0, "k": 100 },
    })
}

fn sampled_transform(nodes: &[&RenderNode], label: &str) -> Result<Value, RenderError> {
    let mut anchors = Vec::with_capacity(nodes.len());
    let mut positions = Vec::with_capacity(nodes.len());
    let mut scales = Vec::with_capacity(nodes.len());
    let mut rotations = Vec::with_capacity(nodes.len());
    let mut skews = Vec::with_capacity(nodes.len());
    let mut opacities = Vec::with_capacity(nodes.len());
    let mut visible = Vec::with_capacity(nodes.len());

    for node in nodes {
        let tr = &node.transform;
        let anchor = tr
            .anchor
            .map(|[ax, ay]| [ax * tr.width, ay * tr.height])
            .unwrap_or([tr.width / 2.0, tr.height / 2.0]);
        let dec = decompose_matrix(&tr.local_matrix, anchor, label)?;
        anchors.push(dec.a.to_vec());
        positions.push(dec.p.to_vec());
        scales.push(dec.s.to_vec());
        rotations.push(dec.r);
        skews.push(dec.sk);
        visible.push(node.visible);
        let op = if node.visible {
            node.opacity.clamp(0.0, 1.0) * 100.0
        } else {
            0.0
        };
        opacities.push(op);
    }

    let vis_switches = visibility_switch_frames(&visible);
    Ok(json!({
        "a": property_nd(&anchors),
        "p": property_nd(&positions),
        "s": property_nd(&scales),
        "r": property_1d(&rotations),
        "sk": property_1d(&skews),
        "sa": { "a": 0, "k": 0 },
        "o": hold_keyframes_at(property_1d(&opacities), &vis_switches),
    }))
}

// ============================================================================
// Colors & Multi-Track Gradients
// ============================================================================

fn parse_color_rgba01(color: &str) -> Result<[f64; 4], RenderError> {
    if color.trim().eq_ignore_ascii_case("none") || color.trim().eq_ignore_ascii_case("transparent")
    {
        return Ok([0.0, 0.0, 0.0, 0.0]);
    }
    let rgba = parse_css_color(color).ok_or_else(|| {
        RenderError::Render(format!(
            "color cannot be represented in Lottie export: {color}"
        ))
    })?;
    Ok([
        rgba.r as f64 / 255.0,
        rgba.g as f64 / 255.0,
        rgba.b as f64 / 255.0,
        rgba.a as f64 / 255.0,
    ])
}

fn schema_gradient_to_geom(g: &kino_schema::Gradient) -> Result<GradientPaint, RenderError> {
    let kind = match g.kind {
        GradientType::Linear => GradientKind::Linear,
        GradientType::Radial => GradientKind::Radial,
        GradientType::Conic => {
            return Err(RenderError::Render(
                "conic gradients are not supported by native Lottie export".to_string(),
            ));
        }
    };
    if g.stops.len() < 2 {
        return Err(RenderError::Render(
            "gradient must have at least two stops for Lottie export".to_string(),
        ));
    }
    Ok(GradientPaint {
        kind,
        angle: g.angle,
        stops: g
            .stops
            .iter()
            .map(|s| GeomGradientStop {
                offset: s.offset,
                color: s.color.clone(),
            })
            .collect(),
    })
}

fn is_paint_none(paint: &Paint) -> bool {
    matches!(paint, Paint::Solid(s) if s.trim().is_empty() || s.trim().eq_ignore_ascii_case("none"))
}

struct GradientTrack {
    kind: GradientKind,
    gradients: Vec<GradientPaint>,
    active: Vec<bool>,
}

fn nearest_idx(len: usize, start: usize, pred: impl Fn(usize) -> bool) -> Option<usize> {
    for dist in 0..len {
        if let Some(prev) = start.checked_sub(dist)
            && pred(prev)
        {
            return Some(prev);
        }
        if start + dist < len && pred(start + dist) {
            return Some(start + dist);
        }
    }
    None
}

fn split_offsets(offsets: &[f64], count: usize) -> Vec<f64> {
    let mut res = offsets.to_vec();
    while res.len() < count {
        let mut widest = -1.0f64;
        let mut at = 0usize;
        for i in 0..res.len().saturating_sub(1) {
            let gap = res[i + 1] - res[i];
            if gap > widest + 1e-9 {
                widest = gap;
                at = i;
            }
        }
        if widest <= 1e-9 {
            res.push(*res.last().unwrap_or(&1.0));
        } else {
            let mid = (res[at] + res[at + 1]) / 2.0;
            res.insert(at + 1, mid);
        }
    }
    res
}

fn lottie_gradient_tracks(
    paints: &[Option<&Paint>],
) -> Result<Option<Vec<GradientTrack>>, RenderError> {
    let mut parsed: Vec<Option<GradientPaint>> = Vec::with_capacity(paints.len());
    let mut max_stops = 0usize;
    for p in paints {
        if let Some(Paint::Gradient(g)) = p {
            let gp = schema_gradient_to_geom(g)?;
            max_stops = max_stops.max(gp.stops.len());
            parsed.push(Some(gp));
        } else {
            parsed.push(None);
        }
    }
    if max_stops == 0 {
        return Ok(None);
    }

    let is_grad = |i: usize| parsed[i].is_some();
    let is_full = |i: usize| {
        parsed[i]
            .as_ref()
            .is_some_and(|g| g.stops.len() == max_stops)
    };
    let offsets_of = |i: usize| -> Vec<f64> {
        parsed[i]
            .as_ref()
            .map(|g| g.stops.iter().map(|s| s.offset).collect())
            .unwrap_or_default()
    };

    let mut normalized = Vec::with_capacity(paints.len());
    for (i, paint) in paints.iter().enumerate() {
        if is_full(i) {
            let g = parsed[i].as_ref().unwrap();
            let offs = offsets_of(i);
            normalized.push(
                resample_gradient(g, &offs)
                    .map_err(|e| RenderError::Render(format!("gradient resample error: {e}")))?,
            );
        } else if is_grad(i) {
            let g = parsed[i].as_ref().unwrap();
            let own = offsets_of(i);
            let source = nearest_idx(paints.len(), i, |other| {
                is_full(other) && union_offsets(&offsets_of(other), &own).len() == max_stops
            });
            let target_offs = match source {
                Some(s) => offsets_of(s),
                None => split_offsets(&own, max_stops),
            };
            normalized.push(
                resample_gradient(g, &target_offs)
                    .map_err(|e| RenderError::Render(format!("gradient resample error: {e}")))?,
            );
        } else {
            let geom_idx = nearest_idx(paints.len(), i, is_grad).unwrap_or(0);
            let full_idx = nearest_idx(paints.len(), i, is_full).unwrap_or(geom_idx);
            let geom = parsed[geom_idx].as_ref().unwrap();
            let offs = offsets_of(full_idx);
            let color = match paint {
                Some(Paint::Solid(c))
                    if !c.trim().is_empty() && !c.trim().eq_ignore_ascii_case("none") =>
                {
                    c.clone()
                }
                _ => "#00000000".to_string(),
            };
            normalized.push(GradientPaint {
                kind: geom.kind,
                angle: finite(geom.angle, 0.0),
                stops: offs
                    .into_iter()
                    .map(|offset| GeomGradientStop {
                        offset,
                        color: color.clone(),
                    })
                    .collect(),
            });
        }
    }

    let mut kinds = Vec::new();
    for g in &normalized {
        if !kinds.contains(&g.kind) {
            kinds.push(g.kind);
        }
    }

    let tracks = kinds
        .into_iter()
        .map(|kind| {
            let active: Vec<bool> = normalized.iter().map(|g| g.kind == kind).collect();
            let gradients: Vec<GradientPaint> = normalized
                .iter()
                .map(|g| GradientPaint {
                    kind,
                    angle: g.angle,
                    stops: g.stops.clone(),
                })
                .collect();
            GradientTrack {
                kind,
                gradients,
                active,
            }
        })
        .collect();
    Ok(Some(tracks))
}

fn gradient_fill_items(
    tracks: &[GradientTrack],
    opacities: &[f64],
    bounds: &[BoundingBox],
    fill_rule: u8,
) -> Result<Vec<Value>, RenderError> {
    let mut items = Vec::with_capacity(tracks.len());
    for track in tracks {
        let track_opacities: Vec<f64> = track
            .active
            .iter()
            .enumerate()
            .map(|(i, &act)| if act { opacities[i] } else { 0.0 })
            .collect();
        let mut has_alpha = false;
        for g in &track.gradients {
            for stop in &g.stops {
                let rgba = parse_color_rgba01(&stop.color)?;
                if (rgba[3] - 1.0).abs() > 1e-6 {
                    has_alpha = true;
                }
            }
        }
        let mut g_vals = Vec::with_capacity(track.gradients.len());
        let mut starts = Vec::with_capacity(track.gradients.len());
        let mut ends = Vec::with_capacity(track.gradients.len());
        for (i, g) in track.gradients.iter().enumerate() {
            let mut row = Vec::new();
            for stop in &g.stops {
                let rgba = parse_color_rgba01(&stop.color)?;
                row.push(stop.offset);
                row.push(rgba[0]);
                row.push(rgba[1]);
                row.push(rgba[2]);
            }
            if has_alpha {
                for stop in &g.stops {
                    let rgba = parse_color_rgba01(&stop.color)?;
                    row.push(stop.offset);
                    row.push(rgba[3] * track_opacities[i]);
                }
            }
            g_vals.push(row);
            let coords = gradient_coordinates(g, bounds[i]);
            starts.push(vec![coords.start.x, coords.start.y]);
            ends.push(vec![coords.end.x, coords.end.y]);
        }

        let mut g_prop = property_nd(&g_vals);
        let mut s_prop = property_nd(&starts);
        let mut e_prop = property_nd(&ends);
        let mut o_prop = if !has_alpha && track_opacities.iter().any(|&v| (v - 1.0).abs() > 1e-6) {
            property_1d(
                &track_opacities
                    .iter()
                    .map(|&v| v * 100.0)
                    .collect::<Vec<_>>(),
            )
        } else {
            json!({ "a": 0, "k": 100 })
        };

        if tracks.len() > 1 {
            let switches = visibility_switch_frames(&track.active);
            o_prop = hold_keyframes_at(o_prop, &switches);
            g_prop = hold_keyframes_at(g_prop, &switches);
            s_prop = hold_keyframes_at(s_prop, &switches);
            e_prop = hold_keyframes_at(e_prop, &switches);
        }

        let stop_count = track.gradients[0].stops.len();
        items.push(json!({
            "ty": "gf",
            "o": o_prop,
            "r": fill_rule,
            "bm": 0,
            "g": { "p": stop_count, "k": g_prop },
            "s": s_prop,
            "e": e_prop,
            "t": if track.kind == GradientKind::Linear { 1 } else { 2 },
            "h": { "a": 0, "k": 0 },
            "a": { "a": 0, "k": 0 },
            "nm": if track.kind == GradientKind::Linear { "Linear Gradient Fill" } else { "Radial Gradient Fill" },
            "hd": false,
        }));
    }
    Ok(items)
}

fn fill_items(
    nodes: &[&RenderNode],
    bounds: &[BoundingBox],
    fill_rule: u8,
) -> Result<Vec<Value>, RenderError> {
    let paints: Vec<Option<&Paint>> = nodes
        .iter()
        .map(|n| {
            if n.fill_enabled && !is_paint_none(&n.fill) {
                Some(&n.fill)
            } else {
                None
            }
        })
        .collect();
    if paints.iter().all(Option::is_none) {
        return Ok(Vec::new());
    }
    if let Some(tracks) = lottie_gradient_tracks(&paints)? {
        let opacities: Vec<f64> = paints
            .iter()
            .map(|p| if p.is_some() { 1.0 } else { 0.0 })
            .collect();
        return gradient_fill_items(&tracks, &opacities, bounds, fill_rule);
    }

    let mut rgb = Vec::with_capacity(nodes.len());
    let mut alpha = Vec::with_capacity(nodes.len());
    for p in paints {
        let rgba = match p {
            Some(Paint::Solid(c)) => parse_color_rgba01(c)?,
            _ => [0.0, 0.0, 0.0, 0.0],
        };
        rgb.push(vec![rgba[0], rgba[1], rgba[2]]);
        alpha.push(rgba[3] * 100.0);
    }
    Ok(vec![json!({
        "ty": "fl",
        "c": property_nd(&rgb),
        "o": property_1d(&alpha),
        "r": fill_rule,
        "bm": 0,
        "nm": "Fill",
        "hd": false,
    })])
}

fn dash_items_from_nodes(nodes: &[&RenderNode]) -> Vec<Value> {
    let dashes: Vec<(Vec<f64>, f64)> = nodes
        .iter()
        .map(|n| {
            let dash = n
                .extra
                .get("strokeDash")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_f64)
                        .filter(|v| v.is_finite() && *v >= 0.0)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let offset = n
                .extra
                .get("strokeDashOffset")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let even = if dash.len() % 2 == 1 {
                let mut dup = dash.clone();
                dup.extend_from_slice(&dash);
                dup
            } else {
                dash
            };
            (even, offset)
        })
        .collect();
    let count = dashes
        .iter()
        .find(|(d, _)| !d.is_empty())
        .map(|(d, _)| d.len());
    let Some(count) = count else {
        return Vec::new();
    };
    if dashes
        .iter()
        .any(|(d, _)| !d.is_empty() && d.len() != count)
    {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(count + 1);
    for idx in 0..count {
        let vals: Vec<f64> = dashes
            .iter()
            .map(|(d, _)| d.get(idx).copied().unwrap_or(0.0))
            .collect();
        out.push(json!({
            "n": if idx % 2 == 1 { "g" } else { "d" },
            "nm": if idx % 2 == 1 { "gap" } else { "dash" },
            "v": property_1d(&vals),
        }));
    }
    let offsets: Vec<f64> = dashes.iter().map(|(_, o)| *o).collect();
    out.push(json!({ "n": "o", "nm": "offset", "v": property_1d(&offsets) }));
    out
}

fn trim_item_from_nodes(nodes: &[&RenderNode]) -> Option<Value> {
    let mut any_trimmed = false;
    let mut starts = Vec::with_capacity(nodes.len());
    let mut ends = Vec::with_capacity(nodes.len());
    let mut offsets = Vec::with_capacity(nodes.len());
    for n in nodes {
        let s = n
            .extra
            .get("trimStart")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .clamp(0.0, 1.0);
        let e = n
            .extra
            .get("trimEnd")
            .and_then(Value::as_f64)
            .unwrap_or(1.0)
            .clamp(0.0, 1.0);
        let o = n
            .extra
            .get("trimOffset")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        if s > 1e-6 || (1.0 - e).abs() > 1e-6 || o.abs() > 1e-6 {
            any_trimmed = true;
        }
        starts.push(s.min(e) * 100.0);
        ends.push(s.max(e) * 100.0);
        offsets.push(o * 360.0);
    }
    any_trimmed.then(|| {
        json!({
            "ty": "tm",
            "s": property_1d(&starts),
            "e": property_1d(&ends),
            "o": property_1d(&offsets),
            "m": 1,
            "nm": "Trim Paths",
            "hd": false,
        })
    })
}

fn stroke_items(
    nodes: &[&RenderNode],
    bounds: &[BoundingBox],
    fill_rule: u8,
) -> Result<Vec<Value>, RenderError> {
    let enabled = nodes
        .iter()
        .any(|n| finite(n.stroke_width, 0.0) > 0.0 && !is_paint_none(&n.stroke));
    if !enabled {
        return Ok(Vec::new());
    }
    let paints: Vec<Option<&Paint>> = nodes
        .iter()
        .map(|n| {
            if finite(n.stroke_width, 0.0) > 0.0 && !is_paint_none(&n.stroke) {
                Some(&n.stroke)
            } else {
                None
            }
        })
        .collect();
    let widths: Vec<f64> = nodes
        .iter()
        .map(|n| finite(n.stroke_width, 0.0).max(0.0))
        .collect();
    let dashes = dash_items_from_nodes(nodes);

    if let Some(tracks) = lottie_gradient_tracks(&paints)? {
        let opacities: Vec<f64> = paints
            .iter()
            .map(|p| if p.is_some() { 1.0 } else { 0.0 })
            .collect();
        let fills = gradient_fill_items(&tracks, &opacities, bounds, fill_rule)?;
        let mut strokes = Vec::with_capacity(fills.len());
        for mut item in fills {
            if let Some(obj) = item.as_object_mut() {
                obj.insert("ty".to_string(), json!("gs"));
                let nm = if obj.get("t").and_then(Value::as_u64) == Some(1) {
                    "Linear Gradient Stroke"
                } else {
                    "Radial Gradient Stroke"
                };
                obj.insert("nm".to_string(), json!(nm));
                obj.insert("w".to_string(), property_1d(&widths));
                obj.insert("lc".to_string(), json!(1));
                obj.insert("lj".to_string(), json!(1));
                obj.insert("ml".to_string(), json!(10));
                if !dashes.is_empty() {
                    obj.insert("d".to_string(), Value::Array(dashes.clone()));
                }
            }
            strokes.push(item);
        }
        return Ok(strokes);
    }

    let mut rgb = Vec::with_capacity(nodes.len());
    let mut alpha = Vec::with_capacity(nodes.len());
    for p in paints {
        let rgba = match p {
            Some(Paint::Solid(c)) => parse_color_rgba01(c)?,
            _ => [0.0, 0.0, 0.0, 0.0],
        };
        rgb.push(vec![rgba[0], rgba[1], rgba[2]]);
        alpha.push(rgba[3] * 100.0);
    }
    let mut st = json!({
        "ty": "st",
        "c": property_nd(&rgb),
        "o": property_1d(&alpha),
        "w": property_1d(&widths),
        "lc": 1,
        "lj": 1,
        "ml": 10,
        "bm": 0,
        "nm": "Stroke",
        "hd": false,
    });
    if !dashes.is_empty()
        && let Some(obj) = st.as_object_mut()
    {
        obj.insert("d".to_string(), Value::Array(dashes));
    }
    Ok(vec![st])
}

// ============================================================================
// Native Effects: Drop Shadow (`ty: 25`) & Gaussian Blur (`ty: 29`)
// ============================================================================

/// Extra padding (px) needed around a node for its blur and drop shadow.
pub fn effect_padding(blur: f64, shadow: Option<&Shadow>) -> f64 {
    let b = finite(blur, 0.0).max(0.0);
    let s = match shadow {
        Some(sh) if shadow_alpha(&sh.color) > 0.0 => {
            finite(sh.x, 0.0).hypot(finite(sh.y, 0.0)) + 2.0 * finite(sh.blur, 0.0).max(0.0)
        }
        _ => 0.0,
    };
    b + s
}

/// Sampled Lottie Drop Shadow effect tracks.
#[derive(Debug, Clone, PartialEq)]
pub struct LottieShadowTracks {
    pub color: Vec<Vec<f64>>,
    pub opacity: Vec<f64>,
    pub direction: Vec<f64>,
    pub distance: Vec<f64>,
    pub softness: Vec<f64>,
}

/// Convert per-frame `Option<&Shadow>` samples into Lottie Drop Shadow tracks.
pub fn lottie_shadow_tracks(
    shadows: &[Option<&Shadow>],
) -> Result<Option<LottieShadowTracks>, RenderError> {
    let count = shadows.len();
    let present: Vec<bool> = shadows
        .iter()
        .map(|s| s.is_some_and(|sh| shadow_alpha(&sh.color) > 0.0))
        .collect();
    if !present.iter().any(|&p| p) {
        return Ok(None);
    }

    let mut colors = Vec::with_capacity(count);
    let mut opacities = Vec::with_capacity(count);
    let mut offsets = Vec::with_capacity(count);
    let mut softness = Vec::with_capacity(count);

    for (i, sh_opt) in shadows.iter().enumerate() {
        let (sh, transparent) = if present[i] {
            (sh_opt.unwrap(), false)
        } else {
            let near = nearest_idx(count, i, |other| present[other]).unwrap_or(0);
            (shadows[near].unwrap(), true)
        };
        let rgba = parse_color_rgba01(&sh.color)?;
        colors.push(vec![rgba[0], rgba[1], rgba[2]]);
        opacities.push(if transparent {
            0.0
        } else {
            (rgba[3] * 255.0).round()
        });
        offsets.push([finite(sh.x, 0.0), finite(sh.y, 0.0)]);
        softness.push(2.0 * finite(sh.blur, 0.0).max(0.0));
    }

    let distances: Vec<f64> = offsets.iter().map(|&[x, y]| x.hypot(y)).collect();
    let has_dir = |i: usize| distances[i] > 1e-9;
    let mut directions = Vec::with_capacity(count);
    for i in 0..count {
        let src = if has_dir(i) {
            i
        } else {
            nearest_idx(count, i, has_dir).unwrap_or(i)
        };
        let [x, y] = offsets[src];
        let deg = y.atan2(x) * 180.0 / std::f64::consts::PI + 90.0;
        if i == 0 {
            directions.push(if deg > 180.0 { deg - 360.0 } else { deg });
        } else {
            let prev = directions[i - 1];
            directions.push(deg + 360.0 * ((prev - deg) / 360.0).round());
        }
    }

    Ok(Some(LottieShadowTracks {
        color: colors,
        opacity: opacities,
        direction: directions,
        distance: distances,
        softness,
    }))
}

fn lottie_native_effects(nodes: &[&RenderNode]) -> Result<Vec<Value>, RenderError> {
    let mut effects = Vec::new();
    let shadows: Vec<Option<&Shadow>> = nodes.iter().map(|n| n.shadow.as_ref()).collect();
    if let Some(tracks) = lottie_shadow_tracks(&shadows)? {
        effects.push(json!({
            "ty": 25,
            "ef": [
                { "ty": 2, "nm": "Shadow Color", "v": property_nd(&tracks.color) },
                { "ty": 0, "nm": "Opacity", "v": property_1d(&tracks.opacity) },
                { "ty": 1, "nm": "Direction", "v": property_1d(&tracks.direction) },
                { "ty": 0, "nm": "Distance", "v": property_1d(&tracks.distance) },
                { "ty": 0, "nm": "Softness", "v": property_1d(&tracks.softness) },
            ],
        }));
    }
    if nodes.iter().any(|n| finite(n.blur, 0.0) > 0.0) {
        let blurs: Vec<f64> = nodes
            .iter()
            .map(|n| finite(n.blur, 0.0).max(0.0) * 5.0 / 3.0)
            .collect();
        effects.push(json!({
            "ty": 29,
            "ef": [
                { "ty": 0, "nm": "", "v": property_1d(&blurs) },
                { "ty": 7, "nm": "", "v": { "a": 0, "k": 1 } },
                { "ty": 7, "nm": "", "v": { "a": 0, "k": 0 } },
            ],
        }));
    }
    Ok(effects)
}

/// Invisible full-frame shape layer keeping SVG effect filter bounds intact.
pub fn transparent_effect_bounds_layer(
    width: f64,
    height: f64,
    frame_count: usize,
    ind: usize,
) -> Value {
    json!({
        "ty": 4,
        "ind": ind,
        "nm": "Effect bounds",
        "ip": 0,
        "op": frame_count,
        "st": 0,
        "ks": static_transform(0.0, 0.0),
        "shapes": [
            {
                "ty": "rc",
                "p": { "a": 0, "k": [round6(width / 2.0), round6(height / 2.0)] },
                "s": { "a": 0, "k": [round6(width), round6(height)] },
                "r": { "a": 0, "k": 0 },
            },
            {
                "ty": "fl",
                "c": { "a": 0, "k": [0, 0, 0] },
                "o": { "a": 0, "k": 0 },
            },
        ],
    })
}

// ============================================================================
// Vector Contours & Shape Serialization
// ============================================================================

fn contour_to_lottie_bezier(contour: &Contour) -> Value {
    let mut vertices = Vec::with_capacity(contour.segments.len() + 1);
    vertices.push(contour.start);
    for seg in &contour.segments {
        vertices.push(seg.end);
    }
    let mut incoming = vec![[0.0, 0.0]; vertices.len()];
    let mut outgoing = vec![[0.0, 0.0]; vertices.len()];
    for (idx, seg) in contour.segments.iter().enumerate() {
        let start = vertices[idx];
        let end = vertices[idx + 1];
        outgoing[idx] = [round6(seg.c1[0] - start[0]), round6(seg.c1[1] - start[1])];
        incoming[idx + 1] = [round6(seg.c2[0] - end[0]), round6(seg.c2[1] - end[1])];
    }
    let v: Vec<[f64; 2]> = vertices
        .into_iter()
        .map(|[x, y]| [round6(x), round6(y)])
        .collect();
    json!({ "c": contour.closed, "v": v, "i": incoming, "o": outgoing })
}

fn outline_contour_to_lottie_bezier(contour: &OutlineContour) -> Value {
    let mut vertices = Vec::with_capacity(contour.segments.len() + 1);
    vertices.push(contour.start);
    for seg in &contour.segments {
        vertices.push(seg.end);
    }
    let mut incoming = vec![[0.0, 0.0]; vertices.len()];
    let mut outgoing = vec![[0.0, 0.0]; vertices.len()];
    for (idx, seg) in contour.segments.iter().enumerate() {
        let start = vertices[idx];
        let end = vertices[idx + 1];
        outgoing[idx] = [round6(seg.c1[0] - start[0]), round6(seg.c1[1] - start[1])];
        incoming[idx + 1] = [round6(seg.c2[0] - end[0]), round6(seg.c2[1] - end[1])];
    }
    let v: Vec<[f64; 2]> = vertices
        .into_iter()
        .map(|[x, y]| [round6(x), round6(y)])
        .collect();
    json!({ "c": contour.closed, "v": v, "i": incoming, "o": outgoing })
}

fn shape_keyframes_property(shapes: &[Value]) -> Value {
    if shapes.is_empty() {
        return json!({ "a": 0, "k": { "c": false, "v": [], "i": [], "o": [] } });
    }
    let first = &shapes[0];
    if shapes.iter().all(|s| s == first) {
        return json!({ "a": 0, "k": first });
    }
    let mut kfs = Vec::with_capacity(shapes.len());
    for (i, s) in shapes.iter().enumerate() {
        if let Some(next) = shapes.get(i + 1) {
            kfs.push(json!({
                "t": i,
                "s": [s],
                "e": [next],
                "i": { "x": 1, "y": 1 },
                "o": { "x": 0, "y": 0 },
            }));
        } else {
            kfs.push(json!({ "t": i, "s": [s], "h": 1 }));
        }
    }
    json!({ "a": 1, "k": kfs })
}

fn contours_to_shape_items(per_frame_contours: &[Vec<Contour>]) -> Vec<Value> {
    let max_contours = per_frame_contours.iter().map(Vec::len).max().unwrap_or(0);
    let empty_bezier = json!({ "c": false, "v": [], "i": [], "o": [] });
    let mut items = Vec::with_capacity(max_contours);
    for c_idx in 0..max_contours {
        let frames: Vec<Value> = per_frame_contours
            .iter()
            .map(|cs| {
                cs.get(c_idx)
                    .map(contour_to_lottie_bezier)
                    .unwrap_or_else(|| empty_bezier.clone())
            })
            .collect();
        items.push(json!({
            "ty": "sh",
            "d": 1,
            "ks": shape_keyframes_property(&frames),
            "nm": format!("Path {}", c_idx + 1),
            "hd": false,
        }));
    }
    items
}

fn make_vector_group(items: Vec<Value>, name: &str) -> Value {
    let np = items.len();
    json!({
        "ty": "gr",
        "it": items,
        "nm": name,
        "np": np,
        "cix": 2,
        "bm": 0,
        "ix": 1,
        "mn": "ADBE Vector Group",
        "hd": false,
    })
}

fn identity_group_transform() -> Value {
    json!({
        "ty": "tr",
        "p": { "a": 0, "k": [0, 0] },
        "a": { "a": 0, "k": [0, 0] },
        "s": { "a": 0, "k": [100, 100] },
        "r": { "a": 0, "k": 0 },
        "o": { "a": 0, "k": 100 },
        "sk": { "a": 0, "k": 0 },
        "sa": { "a": 0, "k": 0 },
        "nm": "Transform",
    })
}

fn build_shape_items(nodes: &[&RenderNode]) -> Result<(Vec<Value>, u8), RenderError> {
    let mut fill_rule = 1u8;
    let first = nodes[0];
    let items = match &first.kind {
        RenderNodeKind::Rectangle { .. } => {
            let has_per_corner = nodes.iter().any(|n| {
                matches!(&n.kind, RenderNodeKind::Rectangle { corner_radii: Some(cr), .. }
                    if cr.iter().any(|&v| (v - cr[0]).abs() > 1e-6))
            });
            if !has_per_corner {
                let centers: Vec<Vec<f64>> = nodes
                    .iter()
                    .map(|n| vec![n.transform.width / 2.0, n.transform.height / 2.0])
                    .collect();
                let sizes: Vec<Vec<f64>> = nodes
                    .iter()
                    .map(|n| vec![n.transform.width.max(0.0), n.transform.height.max(0.0)])
                    .collect();
                let radii: Vec<f64> = nodes
                    .iter()
                    .map(|n| match &n.kind {
                        RenderNodeKind::Rectangle {
                            radius,
                            corner_radii,
                        } => {
                            let spec = RectangleSpec {
                                width: n.transform.width.max(0.0),
                                height: n.transform.height.max(0.0),
                                radius: *radius,
                                corner_radii: *corner_radii,
                            };
                            resolved_corner_radii(&spec).map(|r| r[0]).unwrap_or(0.0)
                        }
                        _ => 0.0,
                    })
                    .collect();
                vec![json!({
                    "ty": "rc",
                    "d": 1,
                    "p": property_nd(&centers),
                    "s": property_nd(&sizes),
                    "r": property_1d(&radii),
                    "nm": "Rectangle",
                    "hd": false,
                })]
            } else {
                let per_frame: Vec<Vec<Contour>> = nodes
                    .iter()
                    .map(|n| {
                        let (radius, corner_radii) = match &n.kind {
                            RenderNodeKind::Rectangle {
                                radius,
                                corner_radii,
                            } => (*radius, *corner_radii),
                            _ => (0.0, None),
                        };
                        rectangle_contours(&RectangleSpec {
                            width: n.transform.width.max(0.0),
                            height: n.transform.height.max(0.0),
                            radius,
                            corner_radii,
                        })
                        .unwrap_or_default()
                    })
                    .collect();
                contours_to_shape_items(&per_frame)
            }
        }
        RenderNodeKind::Ellipse { .. } => {
            let is_plain = nodes.iter().all(|n| {
                matches!(&n.kind, RenderNodeKind::Ellipse { donut, sweep, .. }
                    if donut.abs() < 1e-6 && (*sweep - 1.0).abs() < 1e-6)
            });
            if is_plain {
                let centers: Vec<Vec<f64>> = nodes
                    .iter()
                    .map(|n| vec![n.transform.width / 2.0, n.transform.height / 2.0])
                    .collect();
                let sizes: Vec<Vec<f64>> = nodes
                    .iter()
                    .map(|n| vec![n.transform.width.max(0.0), n.transform.height.max(0.0)])
                    .collect();
                vec![json!({
                    "ty": "el",
                    "d": 1,
                    "p": property_nd(&centers),
                    "s": property_nd(&sizes),
                    "nm": "Ellipse",
                    "hd": false,
                })]
            } else {
                let per_frame: Vec<Vec<Contour>> = nodes
                    .iter()
                    .map(|n| {
                        let (donut, sweep, start_angle) = match &n.kind {
                            RenderNodeKind::Ellipse {
                                donut,
                                sweep,
                                start_angle,
                            } => (*donut, *sweep, *start_angle),
                            _ => (0.0, 1.0, 0.0),
                        };
                        ellipse_contours(&EllipseSpec {
                            width: n.transform.width.max(0.0),
                            height: n.transform.height.max(0.0),
                            donut,
                            sweep,
                            start_angle,
                        })
                        .unwrap_or_default()
                    })
                    .collect();
                contours_to_shape_items(&per_frame)
            }
        }
        RenderNodeKind::Star { .. } => {
            let per_frame: Vec<Vec<Contour>> = nodes
                .iter()
                .map(|n| {
                    let (spikes, star_thickness) = match &n.kind {
                        RenderNodeKind::Star {
                            spikes,
                            star_thickness,
                        } => (*spikes, *star_thickness),
                        _ => (5.0, 0.382),
                    };
                    star_contours(&StarSpec {
                        width: n.transform.width.max(0.0),
                        height: n.transform.height.max(0.0),
                        spikes,
                        star_thickness,
                    })
                    .unwrap_or_default()
                })
                .collect();
            contours_to_shape_items(&per_frame)
        }
        RenderNodeKind::Path { fill_rule: fr, .. } => {
            if *fr == FillRule::Evenodd {
                fill_rule = 2;
            }
            let per_frame: Vec<Vec<Contour>> = nodes
                .iter()
                .map(|n| {
                    if let RenderNodeKind::Path { d, .. } = &n.kind {
                        parse_path(d).unwrap_or_default()
                    } else {
                        Vec::new()
                    }
                })
                .collect();
            contours_to_shape_items(&per_frame)
        }
        RenderNodeKind::Text(_) => {
            // Outlined text via `kino-text` shaped glyph contours.
            let mut contour_shapes = Vec::new();
            if let RenderNodeKind::Text(td) = &first.kind
                && let Some(shaped) = &td.shaped
            {
                for line in &shaped.lines {
                    for glyph in &line.glyphs {
                        if glyph.hidden || glyph.outline.contours.is_empty() {
                            continue;
                        }
                        let gx = line.x + glyph.x;
                        let gy = line.y + glyph.y;
                        for contour in &glyph.outline.contours {
                            let placed = OutlineContour {
                                start: [contour.start[0] + gx, contour.start[1] + gy],
                                segments: contour
                                    .segments
                                    .iter()
                                    .map(|seg| kino_text::CubicSegment {
                                        c1: [seg.c1[0] + gx, seg.c1[1] + gy],
                                        c2: [seg.c2[0] + gx, seg.c2[1] + gy],
                                        end: [seg.end[0] + gx, seg.end[1] + gy],
                                    })
                                    .collect(),
                                closed: contour.closed,
                            };
                            contour_shapes.push(json!({
                                "ty": "sh",
                                "d": 1,
                                "ks": { "a": 0, "k": outline_contour_to_lottie_bezier(&placed) },
                                "nm": format!("Glyph {}", glyph.glyph_id),
                                "hd": false,
                            }));
                        }
                    }
                }
            }
            contour_shapes
        }
        _ => Vec::new(),
    };
    Ok((items, fill_rule))
}

fn node_local_bounds(node: &RenderNode) -> BoundingBox {
    let w = finite(node.transform.width, 0.0).max(0.0);
    let h = finite(node.transform.height, 0.0).max(0.0);
    match &node.kind {
        RenderNodeKind::Path { d, .. } => {
            path_bounds(d).unwrap_or(BoundingBox::new(0.0, 0.0, w, h))
        }
        _ => BoundingBox::new(0.0, 0.0, w, h),
    }
}

/// Measure conservative local-space composition bounds across sampled `RenderTree` frames.
pub fn composition_bounds(frames: &[Vec<RenderNode>]) -> CompositionBounds {
    let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
    let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);

    fn visit(
        nodes: &[RenderNode],
        around: Affine2D,
        min_x: &mut f64,
        min_y: &mut f64,
        max_x: &mut f64,
        max_y: &mut f64,
    ) {
        for node in nodes {
            if !node.visible {
                continue;
            }
            let local = node_local_bounds(node);
            let stroke_factor = match node.stroke_align {
                StrokeAlign::Inside => 0.0,
                StrokeAlign::Outside => 10.0,
                StrokeAlign::Center => 5.0,
            };
            let outset = finite(node.stroke_width, 0.0).max(0.0) * stroke_factor
                + effect_padding(node.blur, node.shadow.as_ref());
            let left = local.x - outset;
            let top = local.y - outset;
            let right = local.x + local.width + outset;
            let bottom = local.y + local.height + outset;
            let world = around.multiply(node.transform.world_matrix);
            let [a, b, c, d, e, f] = world.0;
            for [x, y] in [[left, top], [right, top], [right, bottom], [left, bottom]] {
                let tx = a * x + c * y + e;
                let ty = b * x + d * y + f;
                if tx.is_finite() && ty.is_finite() {
                    *min_x = min_x.min(tx);
                    *min_y = min_y.min(ty);
                    *max_x = max_x.max(tx);
                    *max_y = max_y.max(ty);
                }
            }
            // What is in a nested scene with a camera is laid out in that scene.
            let around = if node.lens.is_some() { world } else { around };
            visit(&node.children, around, min_x, min_y, max_x, max_y);
        }
    }

    for frame_nodes in frames {
        visit(
            frame_nodes,
            Affine2D::IDENTITY,
            &mut min_x,
            &mut min_y,
            &mut max_x,
            &mut max_y,
        );
    }
    if !min_x.is_finite() {
        CompositionBounds {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
        }
    } else {
        CompositionBounds {
            x: round6(min_x),
            y: round6(min_y),
            width: round6((max_x - min_x).max(0.0)),
            height: round6((max_y - min_y).max(0.0)),
        }
    }
}

fn blend_mode_code(mode: &str, warnings: &mut Vec<LottieWarning>) -> u8 {
    match mode.to_ascii_lowercase().as_str() {
        "" | "normal" | "source-over" => 0,
        "multiply" => 1,
        "screen" => 2,
        "overlay" => 3,
        "darken" => 4,
        "lighten" => 5,
        "color-dodge" => 6,
        "color-burn" => 7,
        "hard-light" => 8,
        "soft-light" => 9,
        "difference" => 10,
        "exclusion" => 11,
        "hue" => 12,
        "saturation" => 13,
        "color" => 14,
        "luminosity" => 15,
        other => {
            if !warnings
                .iter()
                .any(|w| w.code == "lottie-blend-mode-normalized")
            {
                warnings.push(LottieWarning {
                    code: "lottie-blend-mode-normalized".to_string(),
                    message: format!("Blend mode \"{other}\" was normalized to normal for Lottie."),
                });
            }
            0
        }
    }
}

fn rounded_box_mask(width: f64, height: f64, radius: f64, corner_radii: Option<[f64; 4]>) -> Value {
    let contours = rectangle_contours(&RectangleSpec {
        width: width.max(0.0),
        height: height.max(0.0),
        radius,
        corner_radii,
    })
    .unwrap_or_default();
    let pt = contours
        .first()
        .map(contour_to_lottie_bezier)
        .unwrap_or_else(|| json!({ "c": true, "v": [[0, 0], [width, 0], [width, height], [0, height]], "i": [[0, 0], [0, 0], [0, 0], [0, 0]], "o": [[0, 0], [0, 0], [0, 0], [0, 0]] }));
    json!({
        "inv": false,
        "mode": "a",
        "pt": { "a": 0, "k": pt },
        "o": { "a": 0, "k": 100 },
        "x": { "a": 0, "k": 0 },
        "nm": "Clip Mask",
    })
}

/// Validate scene features against native Lottie capabilities (`assertLottieFeatures`).
pub fn validate_lottie_features(
    doc: &Document,
    scene_id: &str,
    omit_unsupported_media: bool,
) -> Result<(), RenderError> {
    let scene = doc
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| RenderError::Render(format!("scene not found: {scene_id}")))?;
    for layer in &scene.layers {
        if !layer.visible {
            continue;
        }
        if layer.rotate_x.unwrap_or(0.0).abs() > 1e-6 || layer.rotate_y.unwrap_or(0.0).abs() > 1e-6
        {
            return Err(RenderError::Render(format!(
                "Lottie export cannot yet render 3D tilt on layer \"{}\".",
                layer.name
            )));
        }
        if layer.shadows.as_ref().is_some_and(|s| !s.is_empty()) {
            return Err(RenderError::Render(format!(
                "Lottie export cannot render stacked shadows on layer \"{}\".",
                layer.name
            )));
        }
        if layer.strokes.as_ref().is_some_and(|s| !s.is_empty()) {
            return Err(RenderError::Render(format!(
                "Lottie export cannot render stacked strokes on layer \"{}\".",
                layer.name
            )));
        }
        if layer.background_blur.as_ref().is_some_and(|b| b.enabled)
            || layer.glass.as_ref().is_some_and(|g| g.enabled)
        {
            return Err(RenderError::Render(format!(
                "Lottie export does not support backdrop blur/glass on layer \"{}\".",
                layer.name
            )));
        }
        if layer.layer_type == LayerType::Script {
            return Err(RenderError::Render(format!(
                "Lottie export cannot hold script layer \"{}\".",
                layer.name
            )));
        }
        if !omit_unsupported_media
            && matches!(layer.layer_type, LayerType::Audio | LayerType::Video)
        {
            return Err(RenderError::Render(format!(
                "Lottie export does not support {:?} layer \"{}\".",
                layer.layer_type, layer.name
            )));
        }
    }
    Ok(())
}

/// Encode an `RgbaFrameBuffer` as an inline Lottie PNG data-URI asset entry.
fn make_embedded_image_asset(
    asset_id: &str,
    frame: &RgbaFrameBuffer,
) -> Result<Value, RenderError> {
    let png_bytes = frame.encode_png()?;
    let b64 = BASE64_STANDARD.encode(&png_bytes);
    Ok(json!({
        "id": asset_id,
        "w": frame.width,
        "h": frame.height,
        "u": "",
        "p": format!("data:image/png;base64,{b64}"),
        "e": 1,
    }))
}

fn push_warning(warnings: &mut Vec<LottieWarning>, code: &str, message: impl Into<String>) {
    if !warnings.iter().any(|w| w.code == code) {
        warnings.push(LottieWarning {
            code: code.to_string(),
            message: message.into(),
        });
    }
}

/// Serialize a scene from `doc` into a complete Bodymovin/Lottie JSON document.
pub fn export_lottie_scene(
    doc: &Document,
    scene_id: &str,
    options: &LottieExportOptions<'_>,
) -> Result<LottieExportResult, RenderError> {
    validate_lottie_features(doc, scene_id, options.omit_unsupported_media)?;
    let scene = doc
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| RenderError::Render(format!("scene not found: {scene_id}")))?;

    let fps = finite(options.fps, 60.0).clamp(1.0, 120.0);
    let duration = finite(options.duration.unwrap_or(scene.duration), 1.0).max(1.0 / fps);
    let frame_count = ((duration * fps).round() as usize).max(1);
    let width = scene.width.round().max(1.0) as u32;
    let height = scene.height.round().max(1.0) as u32;

    let mut warnings = Vec::new();
    if scene.finish.is_some() {
        push_warning(
            &mut warnings,
            "lottie-finish-omitted",
            "Scene finish effects (grain, halation, vignette) are omitted in Lottie export.",
        );
    }

    let tree_opts = RenderTreeOptions {
        design: false,
        include_finish: false,
        fonts: options.fonts,
        shape_text: options.fonts.is_some(),
    };

    let mut trees = Vec::with_capacity(frame_count + 1);
    for frame_idx in 0..=frame_count {
        let t = (frame_idx as f64 / fps).min(duration);
        let tree = build_render_tree(doc, scene_id, t, &tree_opts)
            .map_err(|e| RenderError::Render(format!("render tree eval failed at {t}s: {e}")))?;
        trees.push(tree);
    }

    let mut next_ind = 1usize;
    let mut alloc_ind = || {
        let cur = next_ind;
        next_ind += 1;
        cur
    };

    let mut assets: Vec<Value> = Vec::new();
    let mut image_asset_ids: HashMap<String, String> = HashMap::new();
    let mut layers: Vec<Value> = Vec::new();

    // Background plate if scene has a background paint.
    if let Some(bg) = &trees[0].background {
        let bg_solid_or_grad: Vec<Option<&Paint>> =
            trees.iter().map(|t| t.background.as_ref()).collect();
        if !bg_solid_or_grad.iter().all(|p| p.is_none_or(is_paint_none)) {
            let bg_bounds =
                vec![BoundingBox::new(0.0, 0.0, width as f64, height as f64); trees.len()];
            let bg_fill = if let Some(tracks) = lottie_gradient_tracks(&bg_solid_or_grad)? {
                let ops = vec![1.0; trees.len()];
                gradient_fill_items(&tracks, &ops, &bg_bounds, 1)?
            } else {
                let rgba = match bg {
                    Paint::Solid(c) => parse_color_rgba01(c)?,
                    _ => [0.0, 0.0, 0.0, 1.0],
                };
                vec![json!({
                    "ty": "fl",
                    "c": { "a": 0, "k": [round6(rgba[0]), round6(rgba[1]), round6(rgba[2])] },
                    "o": { "a": 0, "k": round6(rgba[3] * 100.0) },
                    "r": 1,
                    "bm": 0,
                    "nm": "Background Fill",
                    "hd": false,
                })]
            };
            let mut items = vec![json!({
                "ty": "rc",
                "d": 1,
                "p": { "a": 0, "k": [width as f64 / 2.0, height as f64 / 2.0] },
                "s": { "a": 0, "k": [width as f64, height as f64] },
                "r": { "a": 0, "k": 0 },
                "nm": "Background Rect",
                "hd": false,
            })];
            items.extend(bg_fill);
            items.push(identity_group_transform());
            layers.push(json!({
                "ddd": 0,
                "ind": alloc_ind(),
                "ty": 4,
                "nm": "Background",
                "sr": 1,
                "ao": 0,
                "ip": 0,
                "op": frame_count,
                "st": 0,
                "bm": 0,
                "ks": static_transform(0.0, 0.0),
                "shapes": [make_vector_group(items, "Background")],
            }));
        }
    }

    // Build per-id sampled node timelines from top-level nodes (and recursively inside groups).
    let root_ids: Vec<String> = trees[0].nodes.iter().map(|n| n.id.clone()).collect();
    let mut ctx = SerializeCtx {
        frame_count,
        options,
        assets: &mut assets,
        image_asset_ids: &mut image_asset_ids,
        warnings: &mut warnings,
        next_ind: &mut next_ind,
        comp_counter: 0,
    };

    for id in &root_ids {
        let sampled: Vec<&RenderNode> = trees
            .iter()
            .filter_map(|t| t.nodes.iter().find(|n| &n.id == id))
            .collect();
        if sampled.is_empty() {
            continue;
        }
        let mut emitted = ctx.serialize_node_track(&sampled, None)?;
        layers.append(&mut emitted);
    }

    // Lottie draws layers top-to-bottom (index 0 on top), whereas kino paints bottom-to-top.
    layers.reverse();

    let animation = json!({
        "v": "5.12.2",
        "fr": round6(fps),
        "ip": 0,
        "op": frame_count,
        "w": width,
        "h": height,
        "nm": scene.name,
        "ddd": 0,
        "assets": assets,
        "layers": layers,
    });

    let json_text = serde_json::to_string(&animation)
        .map_err(|e| RenderError::Render(format!("Lottie JSON serialize error: {e}")))?;

    Ok(LottieExportResult {
        animation,
        json: json_text,
        width,
        height,
        fps,
        frame_count,
        warnings,
    })
}

/// Write a Lottie export directly to a `.json` file on disk.
pub fn write_lottie_file(
    doc: &Document,
    scene_id: &str,
    options: &LottieExportOptions<'_>,
    output_path: impl AsRef<Path>,
) -> Result<LottieExportResult, RenderError> {
    let result = export_lottie_scene(doc, scene_id, options)?;
    let path = output_path.as_ref();
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, result.json.as_bytes())?;
    Ok(result)
}

struct SerializeCtx<'a, 'b> {
    frame_count: usize,
    options: &'a LottieExportOptions<'b>,
    assets: &'a mut Vec<Value>,
    image_asset_ids: &'a mut HashMap<String, String>,
    warnings: &'a mut Vec<LottieWarning>,
    next_ind: &'a mut usize,
    comp_counter: usize,
}

impl<'a, 'b> SerializeCtx<'a, 'b> {
    fn alloc_ind(&mut self) -> usize {
        let cur = *self.next_ind;
        *self.next_ind += 1;
        cur
    }

    fn ensure_image_asset(
        &mut self,
        src: &str,
        target_w: f64,
        target_h: f64,
    ) -> Result<Option<String>, RenderError> {
        if let Some(id) = self.image_asset_ids.get(src) {
            return Ok(Some(id.clone()));
        }
        let Some(orig) = self.options.embedded_images.get(src) else {
            return Ok(None);
        };
        let frame = if let Some(factor) = self.options.image_dpi.factor() {
            let max_w = (target_w * factor).ceil().max(1.0) as u32;
            let max_h = (target_h * factor).ceil().max(1.0) as u32;
            if orig.width > max_w || orig.height > max_h {
                let scale = (max_w as f64 / orig.width as f64)
                    .min(max_h as f64 / orig.height as f64)
                    .min(1.0);
                let nw = ((orig.width as f64 * scale).round() as u32).max(1);
                let nh = ((orig.height as f64 * scale).round() as u32).max(1);
                let img = orig.to_rgba_image()?;
                let resized =
                    image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Lanczos3);
                RgbaFrameBuffer::from_rgba_image(resized)
            } else {
                orig.clone()
            }
        } else {
            orig.clone()
        };

        let asset_id = format!("image_{}", self.image_asset_ids.len());
        let asset = make_embedded_image_asset(&asset_id, &frame)?;
        self.assets.push(asset);
        self.image_asset_ids
            .insert(src.to_string(), asset_id.clone());
        Ok(Some(asset_id))
    }

    fn serialize_node_track(
        &mut self,
        nodes: &[&RenderNode],
        parent_ind: Option<usize>,
    ) -> Result<Vec<Value>, RenderError> {
        let first = nodes[0];
        if first.layer_type == LayerType::Audio {
            push_warning(
                self.warnings,
                "lottie-audio-omitted",
                "Audio layers are omitted from Lottie JSON exports.",
            );
            return Ok(Vec::new());
        }
        if first.layer_type == LayerType::Video {
            push_warning(
                self.warnings,
                "lottie-video-first-frame",
                "Video layers are exported as static first frames or omitted in Lottie.",
            );
            if first
                .media
                .as_ref()
                .and_then(|m| self.options.embedded_images.get(&m.src))
                .is_none()
            {
                return Ok(Vec::new());
            }
        }

        let mut emitted = Vec::new();
        let bm = blend_mode_code(&first.blend_mode, self.warnings);
        let ks = sampled_transform(nodes, &first.name)?;
        let ef = lottie_native_effects(nodes)?;

        // Optional vector matte layer emitted immediately after (so above after reverse).
        let mut tt_code: Option<u8> = None;
        let mut matte_layer: Option<Value> = None;
        if let Some(mask) = &first.mask {
            tt_code = Some(match (mask.mode, mask.invert) {
                (MaskMode::Alpha, false) => 1,
                (MaskMode::Alpha, true) => 2,
                (MaskMode::Luminance, false) => 3,
                (MaskMode::Luminance, true) => 4,
            });
            let mask_tracks: Vec<&RenderNode> = nodes
                .iter()
                .filter_map(|n| n.mask.as_ref().map(|m| m.mask_node.as_ref()))
                .collect();
            if !mask_tracks.is_empty() {
                let mut m_layers = self.serialize_node_track(&mask_tracks, parent_ind)?;
                if let Some(mut ml) = m_layers.pop() {
                    if let Some(obj) = ml.as_object_mut() {
                        obj.insert("td".to_string(), json!(1));
                    }
                    matte_layer = Some(ml);
                }
            }
        }

        // Optional reveal clip mask.
        let mut masks_properties: Vec<Value> = Vec::new();
        if let Some(rev) = &first.reveal {
            if rev.state.softness > 1e-3 {
                push_warning(
                    self.warnings,
                    "lottie-reveal-softness",
                    "Reveal feather softness is approximated with a crisp clip mask in Lottie.",
                );
            }
            let w = first.transform.width.max(0.0);
            let h = first.transform.height.max(0.0);
            let p = rev.state.progress.clamp(0.0, 1.0);
            let (x0, y0, x1, y1) = match rev.state.direction.as_str() {
                "left" => (w * (1.0 - p), 0.0, w, h),
                "up" => (0.0, h * (1.0 - p), w, h),
                "down" => (0.0, 0.0, w, h * p),
                _ => (0.0, 0.0, w * p, h),
            };
            masks_properties.push(json!({
                "inv": rev.state.invert.unwrap_or(false),
                "mode": "a",
                "pt": {
                    "a": 0,
                    "k": {
                        "c": true,
                        "v": [[round6(x0), round6(y0)], [round6(x1), round6(y0)], [round6(x1), round6(y1)], [round6(x0), round6(y1)]],
                        "i": [[0,0],[0,0],[0,0],[0,0]],
                        "o": [[0,0],[0,0],[0,0],[0,0]],
                    }
                },
                "o": { "a": 0, "k": 100 },
                "x": { "a": 0, "k": 0 },
                "nm": "Reveal Mask",
            }));
        }

        match &first.kind {
            RenderNodeKind::Group {
                radius,
                corner_radii,
                clip_content,
                ..
            } => {
                if *clip_content {
                    // Emit a precomposition for clipped groups so children clip cleanly to the box.
                    let comp_id = format!("comp_{}", self.comp_counter);
                    self.comp_counter += 1;
                    let cw = first.transform.width.round().max(1.0) as u32;
                    let ch = first.transform.height.round().max(1.0) as u32;
                    let mut child_layers = Vec::new();
                    let child_ids: Vec<String> =
                        first.children.iter().map(|c| c.id.clone()).collect();
                    for cid in &child_ids {
                        let c_track: Vec<&RenderNode> = nodes
                            .iter()
                            .filter_map(|n| n.children.iter().find(|c| &c.id == cid))
                            .collect();
                        if !c_track.is_empty() {
                            child_layers.append(&mut self.serialize_node_track(&c_track, None)?);
                        }
                    }
                    if !ef.is_empty() {
                        let b_ind = self.alloc_ind();
                        child_layers.push(transparent_effect_bounds_layer(
                            cw as f64,
                            ch as f64,
                            self.frame_count,
                            b_ind,
                        ));
                    }
                    child_layers.reverse();
                    self.assets.push(json!({
                        "id": comp_id,
                        "w": cw,
                        "h": ch,
                        "layers": child_layers,
                    }));

                    masks_properties.push(rounded_box_mask(
                        first.transform.width,
                        first.transform.height,
                        *radius,
                        *corner_radii,
                    ));
                    let mut layer = json!({
                        "ddd": 0,
                        "ind": self.alloc_ind(),
                        "ty": 0,
                        "nm": first.name,
                        "refId": comp_id,
                        "w": cw,
                        "h": ch,
                        "sr": 1,
                        "ao": 0,
                        "ip": 0,
                        "op": self.frame_count,
                        "st": 0,
                        "bm": bm,
                        "ks": ks,
                        "hasMask": true,
                        "masksProperties": masks_properties,
                    });
                    attach_common_fields(&mut layer, parent_ind, tt_code, &ef);
                    emitted.push(layer);
                } else {
                    // Non-clipped group: null parent layer + parented child layers.
                    let group_ind = self.alloc_ind();
                    let mut null_layer = json!({
                        "ddd": 0,
                        "ind": group_ind,
                        "ty": 3,
                        "nm": first.name,
                        "sr": 1,
                        "ao": 0,
                        "ip": 0,
                        "op": self.frame_count,
                        "st": 0,
                        "bm": bm,
                        "ks": ks,
                    });
                    attach_common_fields(&mut null_layer, parent_ind, tt_code, &ef);
                    emitted.push(null_layer);

                    let child_ids: Vec<String> =
                        first.children.iter().map(|c| c.id.clone()).collect();
                    for cid in &child_ids {
                        let c_track: Vec<&RenderNode> = nodes
                            .iter()
                            .filter_map(|n| n.children.iter().find(|c| &c.id == cid))
                            .collect();
                        if !c_track.is_empty() {
                            emitted
                                .append(&mut self.serialize_node_track(&c_track, Some(group_ind))?);
                        }
                    }
                }
            }
            RenderNodeKind::Image {
                radius,
                corner_radii,
            }
            | RenderNodeKind::Video {
                radius,
                corner_radii,
            } => {
                let src = first.media.as_ref().map(|m| m.src.as_str()).unwrap_or("");
                if let Some(asset_id) =
                    self.ensure_image_asset(src, first.transform.width, first.transform.height)?
                {
                    if *radius > 0.0 || corner_radii.is_some() {
                        masks_properties.push(rounded_box_mask(
                            first.transform.width,
                            first.transform.height,
                            *radius,
                            *corner_radii,
                        ));
                    }
                    let mut layer = json!({
                        "ddd": 0,
                        "ind": self.alloc_ind(),
                        "ty": 2,
                        "nm": first.name,
                        "refId": asset_id,
                        "sr": 1,
                        "ao": 0,
                        "ip": 0,
                        "op": self.frame_count,
                        "st": 0,
                        "bm": bm,
                        "ks": ks,
                    });
                    if !masks_properties.is_empty()
                        && let Some(obj) = layer.as_object_mut()
                    {
                        obj.insert("hasMask".to_string(), json!(true));
                        obj.insert(
                            "masksProperties".to_string(),
                            Value::Array(masks_properties),
                        );
                    }
                    attach_common_fields(&mut layer, parent_ind, tt_code, &ef);
                    emitted.push(layer);
                } else {
                    push_warning(
                        self.warnings,
                        "missing-media",
                        format!("Image asset \"{src}\" was not provided for Lottie embedding."),
                    );
                }
            }
            _ => {
                // Vector shape or outlined text layer (`ty: 4`).
                let (mut shape_items, fill_rule) = build_shape_items(nodes)?;
                if let Some(trim) = trim_item_from_nodes(nodes) {
                    shape_items.push(trim);
                }
                let bounds: Vec<BoundingBox> = nodes.iter().map(|n| node_local_bounds(n)).collect();
                let mut strokes = stroke_items(nodes, &bounds, fill_rule)?;
                let mut fills = fill_items(nodes, &bounds, fill_rule)?;
                // In Lottie groups, earlier items draw on top of later items -> stroke above fill.
                shape_items.append(&mut strokes);
                shape_items.append(&mut fills);
                shape_items.push(identity_group_transform());

                let mut layer = json!({
                    "ddd": 0,
                    "ind": self.alloc_ind(),
                    "ty": 4,
                    "nm": first.name,
                    "sr": 1,
                    "ao": 0,
                    "ip": 0,
                    "op": self.frame_count,
                    "st": 0,
                    "bm": bm,
                    "ks": ks,
                    "shapes": [make_vector_group(shape_items, &first.name)],
                });
                if !masks_properties.is_empty()
                    && let Some(obj) = layer.as_object_mut()
                {
                    obj.insert("hasMask".to_string(), json!(true));
                    obj.insert(
                        "masksProperties".to_string(),
                        Value::Array(masks_properties),
                    );
                }
                attach_common_fields(&mut layer, parent_ind, tt_code, &ef);
                emitted.push(layer);
            }
        }

        if let Some(ml) = matte_layer {
            emitted.push(ml);
        }
        Ok(emitted)
    }
}

fn attach_common_fields(
    layer: &mut Value,
    parent_ind: Option<usize>,
    tt_code: Option<u8>,
    ef: &[Value],
) {
    if let Some(obj) = layer.as_object_mut() {
        if let Some(p) = parent_ind {
            obj.insert("parent".to_string(), json!(p));
        }
        if let Some(tt) = tt_code {
            obj.insert("tt".to_string(), json!(tt));
        }
        if !ef.is_empty() {
            obj.insert("ef".to_string(), Value::Array(ef.to_vec()));
        }
    }
}

/// Inspect a serialized Lottie JSON value and extract key stats (`BTreeMap`) for verification.
pub fn summarize_lottie(animation: &Value) -> BTreeMap<String, usize> {
    let mut map = BTreeMap::new();
    let layers = animation
        .get("layers")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let assets = animation
        .get("assets")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    map.insert("layers".to_string(), layers);
    map.insert("assets".to_string(), assets);
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use kino_schema::{
        Gradient, GradientStop, GradientType, LayerType, Paint, Shadow, create_document,
        create_layer,
    };

    #[test]
    fn serializes_shapes_gradients_shadows_blur_and_embedded_images() {
        let mut doc = create_document();
        doc.name = "Lottie Test".into();
        let scene = &mut doc.scenes[0];
        scene.width = 640.0;
        scene.height = 360.0;
        scene.duration = 0.5;
        scene.background = Paint::solid("#101114");

        let mut rect = create_layer(LayerType::Rectangle);
        rect.name = "Card".into();
        rect.x = 40.0;
        rect.y = 40.0;
        rect.width = 200.0;
        rect.height = 120.0;
        rect.radius = 16.0;
        rect.fill = Paint::Gradient(Gradient {
            kind: GradientType::Linear,
            angle: 90.0,
            stops: vec![
                GradientStop {
                    id: None,
                    offset: 0.0,
                    color: "#ff5533".into(),
                    extra: BTreeMap::new(),
                },
                GradientStop {
                    id: None,
                    offset: 1.0,
                    color: "#3355ff".into(),
                    extra: BTreeMap::new(),
                },
            ],
            extra: BTreeMap::new(),
        });
        rect.stroke = Paint::solid("#ffffff");
        rect.stroke_width = 3.0;
        rect.shadow = Some(Shadow {
            color: "#00000080".into(),
            x: 0.0,
            y: 8.0,
            blur: 10.0,
            extra: BTreeMap::new(),
        });
        rect.blur = 3.0;
        scene.layers.push(rect);

        let mut img = create_layer(LayerType::Image);
        img.name = "Badge".into();
        img.src = "badge.png".into();
        img.x = 300.0;
        img.y = 60.0;
        img.width = 64.0;
        img.height = 64.0;
        scene.layers.push(img);

        let mut embedded = HashMap::new();
        embedded.insert(
            "badge.png".to_string(),
            RgbaFrameBuffer::solid(32, 32, [255, 200, 40, 255]).unwrap(),
        );

        let scene_id = doc.scenes[0].id.clone();
        let res = export_lottie_scene(
            &doc,
            &scene_id,
            &LottieExportOptions {
                fps: 30.0,
                duration: Some(0.5),
                image_dpi: LottieImageDpi::X2,
                fonts: None,
                embedded_images: embedded,
                omit_unsupported_media: true,
            },
        )
        .unwrap();

        assert_eq!(res.width, 640);
        assert_eq!(res.height, 360);
        assert_eq!(res.frame_count, 15);
        assert_eq!(res.animation["v"], "5.12.2");
        let assets = res.animation["assets"].as_array().unwrap();
        assert_eq!(assets.len(), 1);
        assert!(
            assets[0]["p"]
                .as_str()
                .unwrap()
                .starts_with("data:image/png;base64,")
        );
        let layers = res.animation["layers"].as_array().unwrap();
        assert_eq!(layers.len(), 3); // Background, Card, Badge
        let card = layers.iter().find(|l| l["nm"] == "Card").unwrap();
        let effects = card["ef"].as_array().unwrap();
        assert_eq!(effects.len(), 2); // Drop shadow (25) + Gaussian blur (29)
        assert_eq!(effects[0]["ty"], 25);
        assert_eq!(effects[1]["ty"], 29);
    }

    #[test]
    fn visibility_hold_keyframes_prevent_crossfade() {
        let vis = [false, false, true, true, false];
        let switches = visibility_switch_frames(&vis);
        assert!(switches.contains(&1));
        assert!(switches.contains(&3));
        let prop = hold_keyframes_at(property_1d(&[0.0, 0.0, 100.0, 100.0, 0.0]), &switches);
        let kfs = prop["k"].as_array().unwrap();
        assert_eq!(kfs[1]["h"], 1);
        assert_eq!(kfs[3]["h"], 1);
        assert!(kfs[1].get("e").is_none());
    }

    #[test]
    fn outlines_real_text_with_font_registry_when_available() {
        let font_path = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/fonts/Inter-400.ttf"
        ));
        if !font_path.exists() {
            return;
        }
        let mut reg = FontRegistry::new();
        reg.register_file(font_path, kino_text::FontRegistrationMetadata::default())
            .unwrap();
        let mut doc = create_document();
        doc.name = "Text Lottie".into();
        let mut text = create_layer(LayerType::Text);
        text.name = "Title".into();
        text.text = "HI".into();
        text.font_family = "Inter".into();
        text.font_size = 48.0;
        text.width = 200.0;
        text.height = 80.0;
        doc.scenes[0].layers.push(text);
        doc.scenes[0].duration = 0.2;
        let scene_id = doc.scenes[0].id.clone();

        let res = export_lottie_scene(
            &doc,
            &scene_id,
            &LottieExportOptions {
                fps: 10.0,
                duration: Some(0.2),
                fonts: Some(&reg),
                ..Default::default()
            },
        )
        .unwrap();
        let title = res.animation["layers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["nm"] == "Title")
            .unwrap();
        let items = title["shapes"][0]["it"].as_array().unwrap();
        let sh_count = items.iter().filter(|i| i["ty"] == "sh").count();
        assert!(
            sh_count >= 2,
            "expected glyph contours for HI, got {sh_count}"
        );
    }
}
