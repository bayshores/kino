//! Native 60fps 2D Metal GPU vector SVG animation engine for crafting stage wordmarks.
//!
//! Each studio phrase is authored as a clean 2D editorial SVG lockup organized into three
//! semantic vector layers (`outline-glyphs`, `hero-glyphs`, `accent-sparks`) with a graceful
//! fallback for flat 2-path silhouettes. Each SVG is parsed ONCE via `usvg` and cached in
//! bounded thread-local LRU storage (`MAX_PARSED_CACHE = 16`). Every frame paints directly on
//! macOS Metal via `gpui::canvas` + `gpui::PathBuilder` + `window.paint_path` with zero
//! per-frame CPU bitmap rasterization, zero texture atlas churn, and zero idle CPU when paused
//! or under Reduce Motion.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Arc;

use gpui::{
    Bounds, Div, FillOptions, FillRule, Hsla, LineCap, LineJoin, PathBuilder, PathStyle, Pixels,
    Point, Rgba, StrokeOptions, Window, canvas, div, point, prelude::*, px,
};

use crate::theme::hex;

/// Maximum parsed vector wordmarks kept in thread-local LRU storage.
const MAX_PARSED_CACHE: usize = 16;

/// Calm editorial sweep period (>= 5.0s per Rule R7) for the traveling fill-reveal and ink-sheen waves.
const EDITORIAL_WAVE_PERIOD_SECS: f32 = 5.2;

/// High-level creative mood of the active agent turn, used to pick an appropriate studio phrase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum WordmarkMood {
    Cooking,
    Editing,
    Sound,
    Polishing,
}

/// Curated 2D editorial SVG wordmarks shown in the center of the crafting stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum StageWordmark {
    KinoCooking,
    FindingRhythm,
    StudyingCraft,
    GatheringPieces,
    CuttingEdit,
    ShapingStory,
    BuildingCut,
    LockingBeat,
    TuningMix,
    CheckingFrame,
    PolishingCut,
}

impl StageWordmark {
    /// Stable identifier used for cross-fade keys and caching.
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::KinoCooking => "kino_cooking",
            Self::FindingRhythm => "finding_rhythm",
            Self::StudyingCraft => "studying_craft",
            Self::GatheringPieces => "gathering_pieces",
            Self::CuttingEdit => "cutting_edit",
            Self::ShapingStory => "shaping_story",
            Self::BuildingCut => "building_cut",
            Self::LockingBeat => "locking_beat",
            Self::TuningMix => "tuning_mix",
            Self::CheckingFrame => "checking_frame",
            Self::PolishingCut => "polishing_cut",
        }
    }

    /// Plain accessible text describing this animated 2D vector wordmark.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::KinoCooking => "kino is cooking",
            Self::FindingRhythm => "finding the rhythm",
            Self::StudyingCraft => "studying the craft",
            Self::GatheringPieces => "gathering the pieces",
            Self::CuttingEdit => "cutting the edit",
            Self::ShapingStory => "shaping the story",
            Self::BuildingCut => "building the cut",
            Self::LockingBeat => "locking to the beat",
            Self::TuningMix => "tuning the mix",
            Self::CheckingFrame => "checking every frame",
            Self::PolishingCut => "polishing the cut",
        }
    }

    /// Raw embedded pure-`<path>` 2D SVG composition.
    fn template_svg(self) -> &'static str {
        match self {
            Self::KinoCooking => include_str!("../assets/stage-wordmarks/kino_cooking.svg"),
            Self::FindingRhythm => include_str!("../assets/stage-wordmarks/finding_rhythm.svg"),
            Self::StudyingCraft => include_str!("../assets/stage-wordmarks/studying_craft.svg"),
            Self::GatheringPieces => {
                include_str!("../assets/stage-wordmarks/gathering_pieces.svg")
            }
            Self::CuttingEdit => include_str!("../assets/stage-wordmarks/cutting_edit.svg"),
            Self::ShapingStory => include_str!("../assets/stage-wordmarks/shaping_story.svg"),
            Self::BuildingCut => include_str!("../assets/stage-wordmarks/building_cut.svg"),
            Self::LockingBeat => include_str!("../assets/stage-wordmarks/locking_beat.svg"),
            Self::TuningMix => include_str!("../assets/stage-wordmarks/tuning_mix.svg"),
            Self::CheckingFrame => include_str!("../assets/stage-wordmarks/checking_frame.svg"),
            Self::PolishingCut => include_str!("../assets/stage-wordmarks/polishing_cut.svg"),
        }
    }

    /// Picks a varied phrase for `(mood, seed)` so each project has its own personality rather
    /// than repeating the exact same phrase every time.
    pub(crate) fn pick(mood: WordmarkMood, seed: u64) -> Self {
        let pool: &[Self] = match mood {
            WordmarkMood::Cooking => &[
                Self::KinoCooking,
                Self::FindingRhythm,
                Self::StudyingCraft,
                Self::GatheringPieces,
            ],
            WordmarkMood::Editing => &[Self::CuttingEdit, Self::ShapingStory, Self::BuildingCut],
            WordmarkMood::Sound => &[Self::LockingBeat, Self::TuningMix],
            WordmarkMood::Polishing => &[Self::CheckingFrame, Self::PolishingCut],
        };
        pool[(seed as usize) % pool.len()]
    }
}

/// Deterministic FNV-1a hash used to vary the wordmark phrase per project ID.
pub(crate) fn project_seed(project_id: &str, title: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let src = if project_id.trim().is_empty() {
        title
    } else {
        project_id
    };
    for b in src.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[derive(Clone, Copy, Debug)]
enum PathSeg {
    MoveTo(f32, f32),
    LineTo(f32, f32),
    QuadTo(f32, f32, f32, f32),
    CubicTo(f32, f32, f32, f32, f32, f32),
    Close,
}

#[derive(Clone, Debug)]
struct VectorGlyph {
    segments: Vec<PathSeg>,
    cx: f32,
    cy: f32,
}

#[derive(Clone, Debug)]
struct ParsedWordmark {
    view_w: f32,
    view_h: f32,
    outline_glyphs: Vec<VectorGlyph>,
    hero_glyphs: Vec<VectorGlyph>,
    accent_sparks: Vec<VectorGlyph>,
}

struct CachedParsedWordmark {
    wordmark: StageWordmark,
    parsed: Arc<ParsedWordmark>,
}

thread_local! {
    static PARSED_CACHE: RefCell<VecDeque<CachedParsedWordmark>> =
        const { RefCell::new(VecDeque::new()) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LayerKind {
    Outline,
    Hero,
    Sparks,
}

fn build_vector_glyph(path: &usvg::Path) -> Option<VectorGlyph> {
    let t = path.abs_transform();
    let map_pt = |pt: usvg::tiny_skia_path::Point| -> (f32, f32) {
        (
            t.sx * pt.x + t.kx * pt.y + t.tx,
            t.ky * pt.x + t.sy * pt.y + t.ty,
        )
    };

    let mut segments = Vec::new();
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut include_pt = |p: (f32, f32)| {
        min_x = min_x.min(p.0);
        min_y = min_y.min(p.1);
        max_x = max_x.max(p.0);
        max_y = max_y.max(p.1);
    };

    for seg in path.data().segments() {
        match seg {
            usvg::tiny_skia_path::PathSegment::MoveTo(p) => {
                let pt = map_pt(p);
                segments.push(PathSeg::MoveTo(pt.0, pt.1));
                include_pt(pt);
            }
            usvg::tiny_skia_path::PathSegment::LineTo(p) => {
                let pt = map_pt(p);
                segments.push(PathSeg::LineTo(pt.0, pt.1));
                include_pt(pt);
            }
            usvg::tiny_skia_path::PathSegment::QuadTo(c, p) => {
                let cp = map_pt(c);
                let pt = map_pt(p);
                segments.push(PathSeg::QuadTo(cp.0, cp.1, pt.0, pt.1));
                include_pt(cp);
                include_pt(pt);
            }
            usvg::tiny_skia_path::PathSegment::CubicTo(c1, c2, p) => {
                let p1 = map_pt(c1);
                let p2 = map_pt(c2);
                let pt = map_pt(p);
                segments.push(PathSeg::CubicTo(p1.0, p1.1, p2.0, p2.1, pt.0, pt.1));
                include_pt(p1);
                include_pt(p2);
                include_pt(pt);
            }
            usvg::tiny_skia_path::PathSegment::Close => {
                segments.push(PathSeg::Close);
            }
        }
    }

    if segments.is_empty() || !min_x.is_finite() || !min_y.is_finite() {
        return None;
    }

    Some(VectorGlyph {
        segments,
        cx: (min_x + max_x) * 0.5,
        cy: (min_y + max_y) * 0.5,
    })
}

struct LayerCollector {
    outline_glyphs: Vec<VectorGlyph>,
    hero_glyphs: Vec<VectorGlyph>,
    accent_sparks: Vec<VectorGlyph>,
    unassigned: Vec<VectorGlyph>,
}

impl LayerCollector {
    fn new() -> Self {
        Self {
            outline_glyphs: Vec::new(),
            hero_glyphs: Vec::new(),
            accent_sparks: Vec::new(),
            unassigned: Vec::new(),
        }
    }

    fn walk_nodes(&mut self, nodes: &[usvg::Node], current_layer: Option<LayerKind>) {
        for node in nodes {
            match node {
                usvg::Node::Group(g) => {
                    let next_layer = match g.id() {
                        "outline-glyphs" => Some(LayerKind::Outline),
                        "hero-glyphs" => Some(LayerKind::Hero),
                        "accent-sparks" => Some(LayerKind::Sparks),
                        _ => current_layer,
                    };
                    self.walk_nodes(g.children(), next_layer);
                }
                usvg::Node::Path(p) => {
                    if let Some(glyph) = build_vector_glyph(p) {
                        match current_layer {
                            Some(LayerKind::Outline) => self.outline_glyphs.push(glyph),
                            Some(LayerKind::Hero) => self.hero_glyphs.push(glyph),
                            Some(LayerKind::Sparks) => self.accent_sparks.push(glyph),
                            None => self.unassigned.push(glyph),
                        }
                    }
                }
                usvg::Node::Text(t) => {
                    self.walk_nodes(t.flattened().children(), current_layer);
                }
                usvg::Node::Image(_) => {}
            }
        }
    }
}

fn parse_svg_wordmark(svg: &str) -> Option<ParsedWordmark> {
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).ok()?;
    let view_w = tree.size().width().max(1.0);
    let view_h = tree.size().height().max(1.0);

    let mut col = LayerCollector::new();
    col.walk_nodes(tree.root().children(), None);

    let has_named = !col.outline_glyphs.is_empty()
        || !col.hero_glyphs.is_empty()
        || !col.accent_sparks.is_empty();

    if !has_named && !col.unassigned.is_empty() {
        let mut iter = col.unassigned.into_iter();
        if let Some(first) = iter.next() {
            col.outline_glyphs.push(first);
        }
        col.hero_glyphs.extend(iter);
    }

    if col.outline_glyphs.is_empty() && col.hero_glyphs.is_empty() && col.accent_sparks.is_empty() {
        return None;
    }

    Some(ParsedWordmark {
        view_w,
        view_h,
        outline_glyphs: col.outline_glyphs,
        hero_glyphs: col.hero_glyphs,
        accent_sparks: col.accent_sparks,
    })
}

fn get_or_parse_wordmark(wordmark: StageWordmark) -> Option<Arc<ParsedWordmark>> {
    if let Some(hit) = PARSED_CACHE.with(|cache| {
        let mut q = cache.borrow_mut();
        if let Some(pos) = q.iter().position(|c| c.wordmark == wordmark) {
            let entry = q.remove(pos)?;
            let parsed = Arc::clone(&entry.parsed);
            q.push_back(entry);
            Some(parsed)
        } else {
            None
        }
    }) {
        return Some(hit);
    }

    let parsed = Arc::new(parse_svg_wordmark(wordmark.template_svg())?);
    PARSED_CACHE.with(|cache| {
        let mut q = cache.borrow_mut();
        q.retain(|c| c.wordmark != wordmark);
        q.push_back(CachedParsedWordmark {
            wordmark,
            parsed: Arc::clone(&parsed),
        });
        while q.len() > MAX_PARSED_CACHE {
            q.pop_front();
        }
    });
    Some(parsed)
}

fn emit_glyph_segments(
    pb: &mut PathBuilder,
    glyph: &VectorGlyph,
    map_pt: impl Fn(f32, f32) -> Point<Pixels>,
) {
    for &seg in &glyph.segments {
        match seg {
            PathSeg::MoveTo(x, y) => pb.move_to(map_pt(x, y)),
            PathSeg::LineTo(x, y) => pb.line_to(map_pt(x, y)),
            PathSeg::QuadTo(cx, cy, x, y) => pb.curve_to(map_pt(x, y), map_pt(cx, cy)),
            PathSeg::CubicTo(c1x, c1y, c2x, c2y, x, y) => {
                pb.cubic_bezier_to(map_pt(x, y), map_pt(c1x, c1y), map_pt(c2x, c2y));
            }
            PathSeg::Close => pb.close(),
        }
    }
}

#[inline]
fn fill_nonzero_builder() -> PathBuilder {
    PathBuilder::fill().with_style(PathStyle::Fill(FillOptions {
        fill_rule: FillRule::NonZero,
    }))
}

#[inline]
fn smooth_stroke_builder(width: Pixels) -> PathBuilder {
    PathBuilder::stroke(width).with_style(PathStyle::Stroke(StrokeOptions {
        line_width: f32::from(width),
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        miter_limit: 4.0,
    }))
}

/// Linear RGBA blend so warm paper chalk and editorial highlights transition cleanly with zero
/// purple hue shift.
#[inline]
fn lerp_hsla(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let u = t.clamp(0.0, 1.0);
    let ra: Rgba = a.into();
    let rb: Rgba = b.into();
    Rgba {
        r: ra.r + (rb.r - ra.r) * u,
        g: ra.g + (rb.g - ra.g) * u,
        b: ra.b + (rb.b - ra.b) * u,
        a: ra.a + (rb.a - ra.a) * u,
    }
    .into()
}

/// Returns the `(min_cx, span_cx)` horizontal range across a row of glyphs for normalized wave
/// progression from `0.0` (leftmost glyph) to `1.0` (rightmost glyph).
fn horizontal_span(glyphs: &[VectorGlyph]) -> (f32, f32) {
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    for g in glyphs {
        min_x = min_x.min(g.cx);
        max_x = max_x.max(g.cx);
    }
    if !min_x.is_finite() || !max_x.is_finite() {
        (0.0, 1.0)
    } else {
        (min_x, (max_x - min_x).max(1.0))
    }
}

#[derive(Clone, Copy)]
struct VectorInkPalette {
    outline_ink: Hsla,
    outline_stroke_alpha: f32,
    hero_ink: Hsla,
    hero_sheen_tint: Hsla,
    spark_ink: Hsla,
}

impl VectorInkPalette {
    fn of(dark: bool) -> Self {
        if dark {
            Self {
                outline_ink: hex(0xf4f2ec),
                outline_stroke_alpha: 0.58,
                hero_ink: hex(0xf4f2ec),
                hero_sheen_tint: hex(0xffe9dc),
                spark_ink: hex(0xff5a36),
            }
        } else {
            Self {
                outline_ink: hex(0x111318),
                outline_stroke_alpha: 0.52,
                hero_ink: hex(0x111318),
                hero_sheen_tint: hex(0x3a241c),
                spark_ink: hex(0xe64522),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_animated_wordmark(
    parsed: &ParsedWordmark,
    bounds: Bounds<Pixels>,
    dark: bool,
    time_secs: f32,
    px_norm: f32,
    py_norm: f32,
    reduce_motion: bool,
    window: &mut Window,
) {
    let bw = f32::from(bounds.size.width).max(1.0);
    let bh = f32::from(bounds.size.height).max(1.0);
    let sx = bw / parsed.view_w;
    let sy = bh / parsed.view_h;
    let scale = sx.min(sy);
    let ox = f32::from(bounds.origin.x) + (bw - parsed.view_w * scale) * 0.5;
    let oy = f32::from(bounds.origin.y) + (bh - parsed.view_h * scale) * 0.5;

    let t = if reduce_motion { 0.0 } else { time_secs };
    let px_n = if reduce_motion {
        0.0
    } else {
        px_norm.clamp(-1.0, 1.0)
    };
    let py_n = if reduce_motion {
        0.0
    } else {
        py_norm.clamp(-1.0, 1.0)
    };

    let pal = VectorInkPalette::of(dark);
    let stroke_scale = scale.clamp(0.70, 1.25);
    let outline_width = px((1.2 * stroke_scale).max(0.85));

    // Shared calm traveling wave coordinate sweeping cleanly left-to-right across [-0.35, +1.35]
    // so both entry and exit vanish softly at zero with zero abrupt wrap-around pop.
    let wave_phase = (t / EDITORIAL_WAVE_PERIOD_SECS).rem_euclid(1.0);
    let line1_wave_x = -0.35 + wave_phase * 1.70;
    let line2_wave_x = -0.35 + ((t / EDITORIAL_WAVE_PERIOD_SECS) - 0.08).rem_euclid(1.0) * 1.70;

    // Layer 1: Line 1 (`outline-glyphs`) - unbroken architectural hollow outline paired with a
    // silky Gaussian traveling fill-reveal wave.
    let (l1_min_x, l1_span_x) = horizontal_span(&parsed.outline_glyphs);
    for glyph in &parsed.outline_glyphs {
        let u = (glyph.cx - l1_min_x) / l1_span_x;
        let bell = if reduce_motion {
            0.0
        } else {
            let d = (u - line1_wave_x) / 0.22;
            (-0.5 * d * d).exp()
        };

        let dx = px_n * 0.85;
        let dy = py_n * 0.55 - bell * 0.65;
        let map_outline =
            |x: f32, y: f32| point(px(ox + (x + dx) * scale), px(oy + (y + dy) * scale));

        let fill_alpha = 0.88 * bell;
        if fill_alpha > 0.015 {
            let mut fill_pb = fill_nonzero_builder();
            emit_glyph_segments(&mut fill_pb, glyph, map_outline);
            if let Ok(path) = fill_pb.build() {
                window.paint_path(path, pal.outline_ink.opacity(fill_alpha));
            }
        }

        let stroke_alpha = (pal.outline_stroke_alpha
            + (0.90 - pal.outline_stroke_alpha) * bell * 0.42)
            .clamp(0.0, 1.0);
        let mut stroke_pb = smooth_stroke_builder(outline_width);
        emit_glyph_segments(&mut stroke_pb, glyph, map_outline);
        if let Ok(path) = stroke_pb.build() {
            window.paint_path(path, pal.outline_ink.opacity(stroke_alpha));
        }
    }

    // Layer 2: Line 2 (`hero-glyphs`) - crisp, undistorted editorial ink with a subtle coordinated
    // vertical float wave (+-1.1px, +-0.8% scale breath) and calm ink-sheen highlight wave.
    let (l2_min_x, l2_span_x) = horizontal_span(&parsed.hero_glyphs);
    for glyph in &parsed.hero_glyphs {
        let u = (glyph.cx - l2_min_x) / l2_span_x;
        let (dy, scale_y, ink_col) = if reduce_motion {
            (0.0, 1.0, pal.hero_ink)
        } else {
            let phase = t * 1.45 - u * 2.8;
            let dy = phase.sin() * 1.1;
            let scale_y = 1.0 + phase.cos() * 0.008;
            let hd = (u - line2_wave_x) / 0.24;
            let sheen = (-0.5 * hd * hd).exp();
            let alpha = 0.86 + 0.14 * sheen;
            let tinted = lerp_hsla(pal.hero_ink, pal.hero_sheen_tint, sheen * 0.22);
            (dy, scale_y, tinted.opacity(alpha))
        };

        let gcy = glyph.cy;
        let hdx = px_n * 1.1;
        let hdy = py_n * 0.7 + dy;
        let mut fill_pb = fill_nonzero_builder();
        emit_glyph_segments(&mut fill_pb, glyph, |x, y| {
            let ty = gcy + (y - gcy) * scale_y + hdy;
            point(px(ox + (x + hdx) * scale), px(oy + ty * scale))
        });
        if let Ok(path) = fill_pb.build() {
            window.paint_path(path, ink_col);
        }
    }

    // Layer 3: Accent sparks (`accent-sparks`, ONLY clean 4-point star `i` dots) - minimal
    // vermilion stars gently rotating and breathing in place with zero surrounding boxes.
    for (i, spark) in parsed.accent_sparks.iter().enumerate() {
        let (angle, scale_s) = if reduce_motion {
            (0.0, 1.0)
        } else {
            let dir = if i % 2 == 0 { 1.0 } else { -1.0 };
            let angle = t * 0.55 * dir;
            let scale_s = 1.01 + (t * 1.35 + i as f32 * 1.2).sin() * 0.09;
            (angle, scale_s)
        };
        let (sin_a, cos_a) = angle.sin_cos();
        let scx = spark.cx;
        let scy = spark.cy;
        let sdx = px_n * 1.0;
        let sdy = py_n * 0.65;

        let mut spark_pb = fill_nonzero_builder();
        emit_glyph_segments(&mut spark_pb, spark, |x, y| {
            let rx = (x - scx) * scale_s;
            let ry = (y - scy) * scale_s;
            let tx = scx + rx * cos_a - ry * sin_a + sdx;
            let ty = scy + rx * sin_a + ry * cos_a + sdy;
            point(px(ox + tx * scale), px(oy + ty * scale))
        });
        if let Ok(path) = spark_pb.build() {
            window.paint_path(path, pal.spark_ink);
        }
    }
}

/// Renders a fixed-size GPUI Metal vector canvas animating `wordmark` live at 60fps.
///
/// The returned box preserves the SVG `viewBox` aspect ratio clamped to `max_w` and never changes
/// size across animation frames, pointer motion, or theme switches.
pub(crate) fn render_animated_wordmark(
    wordmark: StageWordmark,
    max_w: f32,
    dark: bool,
    time_secs: f32,
    px_norm: f32,
    py_norm: f32,
    reduce_motion: bool,
) -> Option<Div> {
    let parsed = get_or_parse_wordmark(wordmark)?;
    let target_w = parsed.view_w.min(max_w.clamp(180.0, 560.0)).max(180.0);
    let scale_logical = target_w / parsed.view_w;
    let wm_w = (parsed.view_w * scale_logical).round().max(16.0);
    let wm_h = (parsed.view_h * scale_logical).round().max(16.0);

    Some(
        div().relative().w(px(wm_w)).h(px(wm_h)).child(
            canvas(
                move |_bounds, _window, _cx| {},
                move |bounds, _, window, _cx| {
                    paint_animated_wordmark(
                        &parsed,
                        bounds,
                        dark,
                        time_secs,
                        px_norm,
                        py_norm,
                        reduce_motion,
                        window,
                    );
                },
            )
            .size_full(),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_WORDMARKS: [StageWordmark; 11] = [
        StageWordmark::KinoCooking,
        StageWordmark::FindingRhythm,
        StageWordmark::StudyingCraft,
        StageWordmark::GatheringPieces,
        StageWordmark::CuttingEdit,
        StageWordmark::ShapingStory,
        StageWordmark::BuildingCut,
        StageWordmark::LockingBeat,
        StageWordmark::TuningMix,
        StageWordmark::CheckingFrame,
        StageWordmark::PolishingCut,
    ];

    #[test]
    fn every_custom_svg_wordmark_parses_cleanly_with_zero_noodle_motif_paths() {
        for wm in ALL_WORDMARKS {
            let raw_svg = wm.template_svg();
            assert!(
                !raw_svg.contains("motif-paths"),
                "wordmark {} must not contain noodle motif-paths",
                wm.key()
            );

            let first = get_or_parse_wordmark(wm)
                .unwrap_or_else(|| panic!("wordmark {} failed to parse", wm.key()));
            let second = get_or_parse_wordmark(wm)
                .unwrap_or_else(|| panic!("wordmark {} failed cache lookup", wm.key()));
            assert!(
                Arc::ptr_eq(&first, &second),
                "wordmark {} must be reused from cache without reparsing",
                wm.key()
            );
            assert_eq!(first.view_w, 540.0);
            assert_eq!(first.view_h, 196.0);
            assert!(
                !first.outline_glyphs.is_empty() && !first.hero_glyphs.is_empty(),
                "wordmark {} must yield both outline and hero vector layers",
                wm.key()
            );

            // Count exact `i` characters in the label and verify accent_sparks matches 1:1.
            let expected_i_dots = wm.label().chars().filter(|&c| c == 'i').count();
            assert_eq!(
                first.accent_sparks.len(),
                expected_i_dots,
                "wordmark {} should have 4-point star sparks strictly for actual `i` dots",
                wm.key()
            );

            for glyph in first.outline_glyphs.iter().chain(first.hero_glyphs.iter()) {
                assert!(!glyph.segments.is_empty());
                assert!(glyph.cx.is_finite() && glyph.cy.is_finite());
            }

            for dark in [true, false] {
                for reduce_motion in [false, true] {
                    assert!(
                        render_animated_wordmark(wm, 520.0, dark, 1.25, 0.15, -0.10, reduce_motion)
                            .is_some(),
                        "wordmark {} failed to build canvas (dark={dark}, reduce_motion={reduce_motion})",
                        wm.key()
                    );
                }
            }
        }
    }

    #[test]
    fn three_layer_contract_parses_named_groups_and_transforms() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 540 196" width="540" height="196">
          <g id="outline-glyphs" transform="translate(10, 5)">
            <path id="o0" d="M 100 40 L 140 40 L 140 80 L 100 80 Z" fill="none" stroke="#ffffff"/>
            <path id="o1" d="M 150 40 L 190 40 L 190 80 L 150 80 Z" fill="none" stroke="#ffffff"/>
          </g>
          <g id="hero-glyphs">
            <path id="h0" d="M 80 110 L 160 110 L 160 180 L 80 180 Z M 100 130 L 100 160 L 140 160 L 140 130 Z" fill="#ffffff"/>
          </g>
          <g id="accent-sparks">
            <path id="s0" d="M 220 20 Q 220 30 230 30 Q 220 30 220 40 Q 220 30 210 30 Q 220 30 220 20 Z" fill="#ff5a36"/>
          </g>
        </svg>"##;

        let parsed = parse_svg_wordmark(svg).expect("parse 3-layer svg");
        assert_eq!(parsed.outline_glyphs.len(), 2);
        assert_eq!(parsed.hero_glyphs.len(), 1);
        assert_eq!(parsed.accent_sparks.len(), 1);

        // Verify abs_transform translate(10, 5) applied to outline glyph coordinates.
        assert!((parsed.outline_glyphs[0].cx - 130.0).abs() < 1.0);
        // Verify spark centroid is centered on (220, 30).
        assert!((parsed.accent_sparks[0].cx - 220.0).abs() < 0.5);
        assert!((parsed.accent_sparks[0].cy - 30.0).abs() < 0.5);
    }

    #[test]
    fn different_project_ids_vary_phrases_across_moods() {
        let mut seen = std::collections::HashSet::new();
        for idx in 0..24 {
            let seed = project_seed(&format!("proj-{idx}"), "demo");
            seen.insert(StageWordmark::pick(WordmarkMood::Cooking, seed));
        }
        assert_eq!(seen.len(), 4);
    }
}
