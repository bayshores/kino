//! Native 60fps 2D Metal GPU vector SVG animation engine for crafting stage wordmarks.
//!
//! Each studio phrase is authored as a pure 2D graphic-design SVG composition organized into
//! four semantic vector layers (`motif-paths`, `outline-glyphs`, `hero-glyphs`, `accent-sparks`)
//! with a graceful fallback for flat 2-path silhouettes. Each SVG is parsed ONCE via `usvg`,
//! pre-flattened into arc-length contours for zero-tessellation stroke-trim tracing, and cached
//! in bounded thread-local LRU storage (`MAX_PARSED_CACHE = 16`). Every frame paints directly
//! on macOS Metal via `gpui::canvas` + `gpui::PathBuilder` + `window.paint_path` with zero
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

/// High-level creative mood of the active agent turn, used to pick an appropriate studio phrase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum WordmarkMood {
    Cooking,
    Editing,
    Sound,
    Polishing,
}

/// Curated 2D graphic-design SVG wordmarks shown in the center of the crafting stage.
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
struct SampledContour {
    points: Vec<(f32, f32)>,
    cum_len: Vec<f32>,
    total_len: f32,
    closed: bool,
}

#[derive(Clone, Debug)]
struct VectorGlyph {
    segments: Vec<PathSeg>,
    cx: f32,
    cy: f32,
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
    contours: Vec<SampledContour>,
}

#[derive(Clone, Debug)]
struct ParsedWordmark {
    view_w: f32,
    view_h: f32,
    motif_paths: Vec<VectorGlyph>,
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
    Motif,
    Outline,
    Hero,
    Sparks,
}

#[inline]
fn dist_2d(a: (f32, f32), b: (f32, f32)) -> f32 {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    (dx * dx + dy * dy).sqrt()
}

fn finalize_contour(points: &mut Vec<(f32, f32)>, closed: bool, out: &mut Vec<SampledContour>) {
    if points.len() < 2 {
        points.clear();
        return;
    }
    let mut cum_len = Vec::with_capacity(points.len());
    cum_len.push(0.0);
    let mut total = 0.0f32;
    for pair in points.windows(2) {
        total += dist_2d(pair[0], pair[1]);
        cum_len.push(total);
    }
    if total > 1.0e-3 {
        out.push(SampledContour {
            points: std::mem::take(points),
            cum_len,
            total_len: total,
            closed,
        });
    } else {
        points.clear();
    }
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
    let mut contours = Vec::new();
    let mut cur_pts: Vec<(f32, f32)> = Vec::new();
    let mut start = (0.0f32, 0.0f32);
    let mut cur = (0.0f32, 0.0f32);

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
                finalize_contour(&mut cur_pts, false, &mut contours);
                let pt = map_pt(p);
                segments.push(PathSeg::MoveTo(pt.0, pt.1));
                include_pt(pt);
                start = pt;
                cur = pt;
                cur_pts.push(pt);
            }
            usvg::tiny_skia_path::PathSegment::LineTo(p) => {
                let pt = map_pt(p);
                segments.push(PathSeg::LineTo(pt.0, pt.1));
                include_pt(pt);
                if dist_2d(cur, pt) > 1.0e-4 {
                    cur_pts.push(pt);
                }
                cur = pt;
            }
            usvg::tiny_skia_path::PathSegment::QuadTo(c, p) => {
                let cp = map_pt(c);
                let pt = map_pt(p);
                segments.push(PathSeg::QuadTo(cp.0, cp.1, pt.0, pt.1));
                let est = dist_2d(cur, cp) + dist_2d(cp, pt);
                let steps = (est / 3.0).ceil().clamp(4.0, 20.0) as usize;
                for k in 1..=steps {
                    let u = k as f32 / steps as f32;
                    let inv = 1.0 - u;
                    let sx = inv * inv * cur.0 + 2.0 * inv * u * cp.0 + u * u * pt.0;
                    let sy = inv * inv * cur.1 + 2.0 * inv * u * cp.1 + u * u * pt.1;
                    let sp = (sx, sy);
                    include_pt(sp);
                    cur_pts.push(sp);
                }
                cur = pt;
            }
            usvg::tiny_skia_path::PathSegment::CubicTo(c1, c2, p) => {
                let p1 = map_pt(c1);
                let p2 = map_pt(c2);
                let pt = map_pt(p);
                segments.push(PathSeg::CubicTo(p1.0, p1.1, p2.0, p2.1, pt.0, pt.1));
                let est = dist_2d(cur, p1) + dist_2d(p1, p2) + dist_2d(p2, pt);
                let steps = (est / 3.0).ceil().clamp(6.0, 28.0) as usize;
                for k in 1..=steps {
                    let u = k as f32 / steps as f32;
                    let inv = 1.0 - u;
                    let b0 = inv * inv * inv;
                    let b1 = 3.0 * inv * inv * u;
                    let b2 = 3.0 * inv * u * u;
                    let b3 = u * u * u;
                    let sx = b0 * cur.0 + b1 * p1.0 + b2 * p2.0 + b3 * pt.0;
                    let sy = b0 * cur.1 + b1 * p1.1 + b2 * p2.1 + b3 * pt.1;
                    let sp = (sx, sy);
                    include_pt(sp);
                    cur_pts.push(sp);
                }
                cur = pt;
            }
            usvg::tiny_skia_path::PathSegment::Close => {
                segments.push(PathSeg::Close);
                if dist_2d(cur, start) > 1.0e-4 {
                    cur_pts.push(start);
                }
                cur = start;
                finalize_contour(&mut cur_pts, true, &mut contours);
            }
        }
    }
    finalize_contour(&mut cur_pts, false, &mut contours);

    if segments.is_empty() || !min_x.is_finite() || !min_y.is_finite() {
        return None;
    }

    Some(VectorGlyph {
        segments,
        cx: (min_x + max_x) * 0.5,
        cy: (min_y + max_y) * 0.5,
        min_x,
        min_y,
        max_x,
        max_y,
        contours,
    })
}

struct LayerCollector {
    motif_paths: Vec<VectorGlyph>,
    outline_glyphs: Vec<VectorGlyph>,
    hero_glyphs: Vec<VectorGlyph>,
    accent_sparks: Vec<VectorGlyph>,
    unassigned: Vec<VectorGlyph>,
}

impl LayerCollector {
    fn new() -> Self {
        Self {
            motif_paths: Vec::new(),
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
                        "motif-paths" => Some(LayerKind::Motif),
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
                            Some(LayerKind::Motif) => self.motif_paths.push(glyph),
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

    let has_named = !col.motif_paths.is_empty()
        || !col.outline_glyphs.is_empty()
        || !col.hero_glyphs.is_empty()
        || !col.accent_sparks.is_empty();

    if !has_named && !col.unassigned.is_empty() {
        // Graceful fallback for flat 2-path SVGs without semantic group IDs:
        // first path becomes the hollow kinetic outline line, remaining paths become hero line.
        let mut iter = col.unassigned.into_iter();
        if let Some(first) = iter.next() {
            col.outline_glyphs.push(first);
        }
        col.hero_glyphs.extend(iter);
    }

    if col.motif_paths.is_empty()
        && col.outline_glyphs.is_empty()
        && col.hero_glyphs.is_empty()
        && col.accent_sparks.is_empty()
    {
        return None;
    }

    Some(ParsedWordmark {
        view_w,
        view_h,
        motif_paths: col.motif_paths,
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

/// Interpolates a point along a pre-sampled contour at normalized arc-length `frac` in `[0, 1]`.
fn sample_contour_point(contour: &SampledContour, frac: f32) -> Option<(f32, f32)> {
    if contour.points.len() < 2 || contour.total_len <= 1.0e-4 {
        return None;
    }
    let target = frac.rem_euclid(1.0) * contour.total_len;
    let idx = contour
        .cum_len
        .partition_point(|&d| d < target)
        .saturating_sub(1)
        .min(contour.points.len() - 2);
    let d0 = contour.cum_len[idx];
    let d1 = contour.cum_len[idx + 1];
    let seg_len = (d1 - d0).max(1.0e-5);
    let u = ((target - d0) / seg_len).clamp(0.0, 1.0);
    let p0 = contour.points[idx];
    let p1 = contour.points[idx + 1];
    Some((p0.0 + (p1.0 - p0.0) * u, p0.1 + (p1.1 - p0.1) * u))
}

/// Appends a single monotonic `[start_frac, end_frac]` arc-length slice (`0 <= start < end <= 1`)
/// to `pb`. When `continue_path` is true, joins smoothly without issuing a new `move_to`.
fn append_contour_slice(
    pb: &mut PathBuilder,
    contour: &SampledContour,
    start_frac: f32,
    end_frac: f32,
    continue_path: bool,
    map_pt: &impl Fn(f32, f32) -> Point<Pixels>,
) {
    if contour.points.len() < 2 || contour.total_len <= 1.0e-4 || end_frac <= start_frac + 1.0e-4 {
        return;
    }
    let s_dist = start_frac.clamp(0.0, 1.0) * contour.total_len;
    let e_dist = end_frac.clamp(0.0, 1.0) * contour.total_len;
    if e_dist <= s_dist + 1.0e-4 {
        return;
    }

    let n = contour.points.len();
    let i0 = contour
        .cum_len
        .partition_point(|&d| d < s_dist)
        .saturating_sub(1)
        .min(n - 2);
    let d0 = contour.cum_len[i0];
    let d1 = contour.cum_len[i0 + 1];
    let u0 = ((s_dist - d0) / (d1 - d0).max(1.0e-5)).clamp(0.0, 1.0);
    let p0 = contour.points[i0];
    let p1 = contour.points[i0 + 1];
    let start_xy = (p0.0 + (p1.0 - p0.0) * u0, p0.1 + (p1.1 - p0.1) * u0);

    if continue_path {
        pb.line_to(map_pt(start_xy.0, start_xy.1));
    } else {
        pb.move_to(map_pt(start_xy.0, start_xy.1));
    }

    let mut idx = i0 + 1;
    while idx < n && contour.cum_len[idx] < e_dist {
        let pt = contour.points[idx];
        pb.line_to(map_pt(pt.0, pt.1));
        idx += 1;
    }

    if idx < n {
        let prev = idx.saturating_sub(1);
        let pd0 = contour.cum_len[prev];
        let pd1 = contour.cum_len[idx];
        let ue = ((e_dist - pd0) / (pd1 - pd0).max(1.0e-5)).clamp(0.0, 1.0);
        let ep0 = contour.points[prev];
        let ep1 = contour.points[idx];
        let end_xy = (ep0.0 + (ep1.0 - ep0.0) * ue, ep0.1 + (ep1.1 - ep0.1) * ue);
        pb.line_to(map_pt(end_xy.0, end_xy.1));
    }
}

/// Traces `[start_t, end_t]` along `contour` with seamless wrap-around for closed contours and
/// clean split subpaths for open curves (never bridging end back to start on open paths).
fn trim_contour(
    pb: &mut PathBuilder,
    contour: &SampledContour,
    start_t: f32,
    end_t: f32,
    map_pt: &impl Fn(f32, f32) -> Point<Pixels>,
) {
    let span = (end_t - start_t).clamp(0.0, 1.0);
    if span <= 1.0e-4 {
        return;
    }
    let a = start_t.rem_euclid(1.0);
    let b = a + span;
    if b <= 1.0 {
        append_contour_slice(pb, contour, a, b, false, map_pt);
    } else {
        append_contour_slice(pb, contour, a, 1.0, false, map_pt);
        let tail = (b - 1.0).clamp(0.0, 1.0);
        if tail > 1.0e-4 {
            append_contour_slice(pb, contour, 0.0, tail, contour.closed, map_pt);
        }
    }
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

/// Linear RGBA blend so warm chalk and vermilion transition cleanly with zero purple hue shift.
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

#[derive(Clone, Copy)]
struct VectorInkPalette {
    hero_fill: Hsla,
    hero_echo_base: Hsla,
    hero_echo_accent: Hsla,
    outline_base: Hsla,
    outline_trace: Hsla,
    outline_tip: Hsla,
    spark_primary: Hsla,
    spark_secondary: Hsla,
    motif_base: Hsla,
    motif_dash_primary: Hsla,
    motif_dash_secondary: Hsla,
}

impl VectorInkPalette {
    fn of(dark: bool) -> Self {
        if dark {
            Self {
                hero_fill: hex(0xf4f2ec),
                hero_echo_base: hex(0xf4f2ec).opacity(0.24),
                hero_echo_accent: hex(0xff5a36).opacity(0.38),
                outline_base: hex(0xf4f2ec).opacity(0.42),
                outline_trace: hex(0xf4f2ec).opacity(0.95),
                outline_tip: hex(0xff5a36).opacity(0.96),
                spark_primary: hex(0xff5a36),
                spark_secondary: hex(0xf4f2ec),
                motif_base: hex(0xf4f2ec).opacity(0.16),
                motif_dash_primary: hex(0xff5a36).opacity(0.72),
                motif_dash_secondary: hex(0x38d9c0).opacity(0.55),
            }
        } else {
            Self {
                hero_fill: hex(0x111318),
                hero_echo_base: hex(0x111318).opacity(0.20),
                hero_echo_accent: hex(0xe64522).opacity(0.32),
                outline_base: hex(0x111318).opacity(0.38),
                outline_trace: hex(0x111318).opacity(0.92),
                outline_tip: hex(0xe64522).opacity(0.95),
                spark_primary: hex(0xe64522),
                spark_secondary: hex(0x111318),
                motif_base: hex(0x111318).opacity(0.15),
                motif_dash_primary: hex(0xe64522).opacity(0.72),
                motif_dash_secondary: hex(0x0d9488).opacity(0.55),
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
    let stroke_scale = scale.clamp(0.68, 1.25);
    let sw = |base_px: f32| px((base_px * stroke_scale).max(0.8));

    // Layer 1: Motif paths behind typography (base vector stroke + traveling kinetic trim +
    // leading 2D diamond keyframe marker on the primary motif path).
    for (i, motif) in parsed.motif_paths.iter().enumerate() {
        let mdx = px_n * 0.9;
        let mdy = py_n * 0.6;
        let map_motif =
            |x: f32, y: f32| point(px(ox + (x + mdx) * scale), px(oy + (y + mdy) * scale));

        let mut base_pb = smooth_stroke_builder(sw(1.15));
        emit_glyph_segments(&mut base_pb, motif, map_motif);
        if let Ok(path) = base_pb.build() {
            window.paint_path(path, pal.motif_base);
        }

        let head = if reduce_motion {
            (0.62 + i as f32 * 0.23).rem_euclid(1.0)
        } else {
            (t * 0.34 + i as f32 * 0.31).rem_euclid(1.0)
        };
        let dash_col = if i % 2 == 0 {
            pal.motif_dash_primary
        } else {
            pal.motif_dash_secondary
        };

        let mut trim_pb = smooth_stroke_builder(sw(1.55));
        for contour in &motif.contours {
            trim_contour(&mut trim_pb, contour, head - 0.28, head, &map_motif);
        }
        if let Ok(path) = trim_pb.build() {
            window.paint_path(path, dash_col);
        }

        if i == 0
            && let Some(first_contour) = motif.contours.first()
            && let Some((kx, ky)) = sample_contour_point(first_contour, head)
        {
            let center = map_motif(kx, ky);
            let r = px(3.1 * stroke_scale);
            let mut diamond = fill_nonzero_builder();
            diamond.move_to(point(center.x, center.y - r));
            diamond.line_to(point(center.x + r, center.y));
            diamond.line_to(point(center.x, center.y + r));
            diamond.line_to(point(center.x - r, center.y));
            diamond.close();
            if let Ok(path) = diamond.build() {
                window.paint_path(path, pal.spark_primary);
            }
        }
    }

    // Layer 2: Line 1 hollow outline glyphs with live animated SVG contour line-draw tracing.
    for (i, glyph) in parsed.outline_glyphs.iter().enumerate() {
        let dy = if reduce_motion {
            0.0
        } else {
            (t * 2.1 - i as f32 * 0.42).sin() * 1.8
        };
        let dx = px_n * 1.1;
        let dy_total = dy + py_n * 0.8;
        let map_outline =
            |x: f32, y: f32| point(px(ox + (x + dx) * scale), px(oy + (y + dy_total) * scale));

        let mut base_pb = smooth_stroke_builder(sw(1.35));
        emit_glyph_segments(&mut base_pb, glyph, map_outline);
        if let Ok(path) = base_pb.build() {
            window.paint_path(path, pal.outline_base);
        }

        let head = if reduce_motion {
            (0.60 + i as f32 * 0.09).rem_euclid(1.0)
        } else {
            (t * 0.28 - i as f32 * 0.08).rem_euclid(1.0)
        };

        let mut trace_pb = smooth_stroke_builder(sw(1.85));
        for contour in &glyph.contours {
            trim_contour(
                &mut trace_pb,
                contour,
                head - 0.34,
                head - 0.10,
                &map_outline,
            );
        }
        if let Ok(path) = trace_pb.build() {
            window.paint_path(path, pal.outline_trace);
        }

        let mut tip_pb = smooth_stroke_builder(sw(2.0));
        for contour in &glyph.contours {
            trim_contour(&mut tip_pb, contour, head - 0.12, head, &map_outline);
        }
        if let Ok(path) = tip_pb.build() {
            window.paint_path(path, pal.outline_tip);
        }
    }

    // Layer 3: Line 2 bold 2D graphic-design hero glyphs with 2D kinetic offset wireframe echo
    // and rhythmic traveling highlight wave.
    let hero_count = parsed.hero_glyphs.len().max(1) as f32;
    let wave_pos = if reduce_motion {
        -10.0
    } else {
        (t / 3.4).fract() * (hero_count + 2.4) - 1.2
    };

    for (i, glyph) in parsed.hero_glyphs.iter().enumerate() {
        let dist = (i as f32 - wave_pos).abs();
        let raw_pulse = (1.0 - dist / 1.35).clamp(0.0, 1.0);
        let pulse = raw_pulse * raw_pulse * (3.0 - 2.0 * raw_pulse);

        let (dy, scale_y, echo_dx, echo_dy) = if reduce_motion {
            (0.0, 1.0, 3.2, 2.8)
        } else {
            let phase = t * 2.0 - i as f32 * 0.36;
            let dy = phase.sin() * 2.4 - pulse * 1.5;
            let scale_y = 1.0 + (phase * 0.5).cos() * 0.022 + pulse * 0.015;
            let echo_dx = 3.2 + (t * 1.15).sin() * 1.4 + px_n * 2.4;
            let echo_dy = 2.8 + (t * 0.95).cos() * 1.2 + py_n * 1.6;
            (dy, scale_y, echo_dx, echo_dy)
        };

        let gcy = glyph.cy;

        // Pass 1: 2D offset wireframe echo shifted cleanly behind the solid letterform.
        let echo_col = lerp_hsla(pal.hero_echo_base, pal.hero_echo_accent, pulse);
        let mut echo_pb = smooth_stroke_builder(sw(1.15));
        emit_glyph_segments(&mut echo_pb, glyph, |x, y| {
            let tx = x + echo_dx;
            let ty = gcy + (y - gcy) * scale_y + dy + echo_dy;
            point(px(ox + tx * scale), px(oy + ty * scale))
        });
        if let Ok(path) = echo_pb.build() {
            window.paint_path(path, echo_col);
        }

        // Pass 2: Bold 2D solid editorial ink fill (NonZero winding preserves counters and joints).
        let mut fill_pb = fill_nonzero_builder();
        emit_glyph_segments(&mut fill_pb, glyph, |x, y| {
            let ty = gcy + (y - gcy) * scale_y + dy;
            point(px(ox + x * scale), px(oy + ty * scale))
        });
        if let Ok(path) = fill_pb.build() {
            window.paint_path(path, pal.hero_fill);
        }
    }

    // Layer 4: Rotating 2D 4-point accent sparks and `i` dots with scale pulse.
    for (i, spark) in parsed.accent_sparks.iter().enumerate() {
        let (angle, scale_s) = if reduce_motion {
            (0.0, 1.0)
        } else {
            let dir = if i % 2 == 0 { 1.0 } else { -1.0 };
            let speed = 0.85 + (i % 2) as f32 * 0.35;
            let angle = t * speed * dir;
            let scale_s = 1.0 + (t * 2.6 + i as f32 * 1.3).sin() * 0.14;
            (angle, scale_s)
        };
        let (sin_a, cos_a) = angle.sin_cos();
        let scx = spark.cx;
        let scy = spark.cy;
        let sdx = px_n * 1.6;
        let sdy = py_n * 1.2;

        let mut spark_pb = fill_nonzero_builder();
        emit_glyph_segments(&mut spark_pb, spark, |x, y| {
            let rx = (x - scx) * scale_s;
            let ry = (y - scy) * scale_s;
            let tx = scx + rx * cos_a - ry * sin_a + sdx;
            let ty = scy + rx * sin_a + ry * cos_a + sdy;
            point(px(ox + tx * scale), px(oy + ty * scale))
        });
        let spark_col = if i % 2 == 0 {
            pal.spark_primary
        } else {
            pal.spark_secondary
        };
        if let Ok(path) = spark_pb.build() {
            window.paint_path(path, spark_col);
        }

        // Razor-thin counter-rotating hairline diamond halo on the primary spark.
        if i == 0 {
            let span = (spark.max_x - spark.min_x).max(spark.max_y - spark.min_y);
            let halo_r = (span * 0.72).clamp(6.0, 16.0);
            let (h_sin, h_cos) = (-angle * 0.7).sin_cos();
            let halo_pt = |lx: f32, ly: f32| {
                let tx = scx + lx * h_cos - ly * h_sin + sdx;
                let ty = scy + lx * h_sin + ly * h_cos + sdy;
                point(px(ox + tx * scale), px(oy + ty * scale))
            };
            let mut halo_pb = smooth_stroke_builder(sw(0.9));
            halo_pb.move_to(halo_pt(0.0, -halo_r));
            halo_pb.line_to(halo_pt(halo_r, 0.0));
            halo_pb.line_to(halo_pt(0.0, halo_r));
            halo_pb.line_to(halo_pt(-halo_r, 0.0));
            halo_pb.close();
            if let Ok(path) = halo_pb.build() {
                window.paint_path(path, pal.spark_primary.opacity(0.42));
            }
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
    fn every_custom_svg_wordmark_parses_and_caches_cleanly() {
        for wm in ALL_WORDMARKS {
            let first = get_or_parse_wordmark(wm)
                .unwrap_or_else(|| panic!("wordmark {} failed to parse", wm.key()));
            let second = get_or_parse_wordmark(wm)
                .unwrap_or_else(|| panic!("wordmark {} failed cache lookup", wm.key()));
            assert!(
                Arc::ptr_eq(&first, &second),
                "wordmark {} must be reused from cache without reparsing",
                wm.key()
            );
            assert!(first.view_w >= 200.0 && first.view_h >= 80.0);
            assert!(
                !first.outline_glyphs.is_empty() && !first.hero_glyphs.is_empty(),
                "wordmark {} must yield both outline and hero vector layers",
                wm.key()
            );
            for glyph in first.outline_glyphs.iter().chain(first.hero_glyphs.iter()) {
                assert!(!glyph.segments.is_empty());
                assert!(!glyph.contours.is_empty());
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
    fn four_layer_contract_parses_named_groups_and_transforms() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 520 210" width="520" height="210">
          <g id="motif-paths" transform="translate(10, 5)">
            <path id="m0" d="M 20 100 C 120 40 240 160 460 95" fill="none" stroke="#ffffff"/>
          </g>
          <g id="outline-glyphs">
            <path id="o0" d="M 100 40 L 140 40 L 140 80 L 100 80 Z" fill="#ffffff"/>
            <path id="o1" d="M 150 40 L 190 40 L 190 80 L 150 80 Z" fill="#ffffff"/>
          </g>
          <g id="hero-glyphs">
            <path id="h0" d="M 80 110 L 160 110 L 160 180 L 80 180 Z M 100 130 L 100 160 L 140 160 L 140 130 Z" fill="#ffffff"/>
          </g>
          <g id="accent-sparks">
            <path id="s0" d="M 220 20 Q 220 30 230 30 Q 220 30 220 40 Q 220 30 210 30 Q 220 30 220 20 Z" fill="#ffffff"/>
          </g>
        </svg>"##;

        let parsed = parse_svg_wordmark(svg).expect("parse 4-layer svg");
        assert_eq!(parsed.motif_paths.len(), 1);
        assert_eq!(parsed.outline_glyphs.len(), 2);
        assert_eq!(parsed.hero_glyphs.len(), 1);
        assert_eq!(parsed.accent_sparks.len(), 1);

        // Verify abs_transform translate(10, 5) applied to motif path endpoints.
        assert!((parsed.motif_paths[0].min_x - 30.0).abs() < 1.0);
        assert!(!parsed.motif_paths[0].contours[0].closed);

        // Verify compound hero glyph preserves both outer and inner counter contours.
        assert_eq!(parsed.hero_glyphs[0].contours.len(), 2);
        assert!(parsed.hero_glyphs[0].contours[0].closed);
        assert!(parsed.hero_glyphs[0].contours[1].closed);

        // Verify spark centroid is centered on (220, 30).
        assert!((parsed.accent_sparks[0].cx - 220.0).abs() < 0.5);
        assert!((parsed.accent_sparks[0].cy - 30.0).abs() < 0.5);
    }

    #[test]
    fn contour_trimming_wraps_closed_and_splits_open_cleanly() {
        let closed = SampledContour {
            points: vec![
                (0.0, 0.0),
                (10.0, 0.0),
                (10.0, 10.0),
                (0.0, 10.0),
                (0.0, 0.0),
            ],
            cum_len: vec![0.0, 10.0, 20.0, 30.0, 40.0],
            total_len: 40.0,
            closed: true,
        };
        let open = SampledContour {
            points: vec![(0.0, 0.0), (20.0, 0.0), (40.0, 0.0)],
            cum_len: vec![0.0, 20.0, 40.0],
            total_len: 40.0,
            closed: false,
        };
        let map_id = |x: f32, y: f32| point(px(x), px(y));

        // Wrap-around across 0.0 on both closed and open contours builds valid paths.
        let mut pb_closed = smooth_stroke_builder(px(1.5));
        trim_contour(&mut pb_closed, &closed, -0.15, 0.20, &map_id);
        assert!(pb_closed.build().is_ok());

        let mut pb_open = smooth_stroke_builder(px(1.5));
        trim_contour(&mut pb_open, &open, 0.85, 1.15, &map_id);
        assert!(pb_open.build().is_ok());

        // Midpoint sampling hits exact coordinates.
        let mid = sample_contour_point(&open, 0.5).expect("midpoint");
        assert!((mid.0 - 20.0).abs() < 1.0e-3 && mid.1.abs() < 1.0e-3);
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
