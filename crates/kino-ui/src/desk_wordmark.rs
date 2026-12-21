//! Native 60fps 2D Metal GPU vector SVG motion-graphics engine for crafting stage titles.
//!
//! Each project pseudorandomly receives one of 20 bespoke 2D anime/graphic-design SVG lockups
//! (no manual cycle button). Every SVG is parsed once via `usvg` into cached bezier geometry with
//! exact fill colors, stroke info, arc lengths, and spatial clusters (`MAX_PARSED_CACHE = 24`).
//! Each frame manipulates the real SVG vector paths directly on macOS Metal via
//! `gpui::canvas` + `gpui::PathBuilder` + `window.paint_path` using 8 choreographed 12-20fps
//! anime motion engines: katana slice splits, De Casteljau bezier brush draw-on + cel ink boil,
//! opposing print-plate snaps, horizontal slit-scan beat pulses, film-splice column cascades,
//! affine origami facet unfolding, cutout collage stamps, and diagonal blade-glint sweeps.
//!
//! Zero per-frame bitmap rasterization, zero wrapper bobbing, zero corner brackets, zero glowy
//! orbs, zero camera shutter icons, and zero idle CPU when paused or under Reduce Motion.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::f32::consts::TAU;
use std::sync::Arc;

use gpui::{
    Bounds, Div, FillOptions, FillRule, Hsla, LineCap, LineJoin, PathBuilder, PathStyle, Pixels,
    Point, Rgba, StrokeOptions, Window, canvas, div, point, prelude::*, px,
};

/// Maximum parsed vector wordmarks kept in thread-local LRU storage.
const MAX_PARSED_CACHE: usize = 24;

/// Calm base loop period (>= 5.0s per Rule R7) inside which snappy cel impact beats fire.
const CHOREO_LOOP_SECS: f32 = 5.4;

/// Entrance animation length (seconds) for the crisp one-shot title-card reveal on mount.
const ENTRANCE_SECS: f32 = 0.62;

/// Number of horizontal scanline bands used by slit-scan shear choreographies.
const SLIT_BANDS: usize = 8;

/// Number of horizontal letter-cluster columns used for staggered cascades.
const CLUSTER_COUNT: usize = 6;

/// 14-degree diagonal katana slash direction (cos, sin).
const SLASH_ANGLE_RAD: f32 = -14.0_f32 * std::f32::consts::PI / 180.0;

/// Eight distinct SVG-path-manipulating anime motion choreographies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum MotionChoreography {
    KatanaSlice,
    SumiBrushDraw,
    CelPlateSnap,
    SlitScanPulse,
    SpliceCascade,
    OrigamiUnfold,
    CollageStamp,
    BladeGlintSheen,
}

/// 20 curated bespoke 2D graphic-design SVG wordmarks shown in the center of the crafting stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum StageWordmark {
    KinoIsCooking,
    LetKinoCook,
    InTheLab,
    LockedIn,
    CookingItUp,
    InTheKitchen,
    WorkingOnIt,
    OnTheEdit,
    CuttingItUp,
    MakingItHit,
    HoldOn,
    WatchThis,
    WaitForIt,
    GettingToWork,
    PuttingItTogether,
    InTheZone,
    BuildingNow,
    MixingItUp,
    StayTuned,
    DialedIn,
}

impl StageWordmark {
    /// Complete catalog of all 20 bespoke crafting-stage SVG wordmarks.
    pub(crate) const ALL: [Self; 20] = [
        Self::KinoIsCooking,
        Self::LetKinoCook,
        Self::InTheLab,
        Self::LockedIn,
        Self::CookingItUp,
        Self::InTheKitchen,
        Self::WorkingOnIt,
        Self::OnTheEdit,
        Self::CuttingItUp,
        Self::MakingItHit,
        Self::HoldOn,
        Self::WatchThis,
        Self::WaitForIt,
        Self::GettingToWork,
        Self::PuttingItTogether,
        Self::InTheZone,
        Self::BuildingNow,
        Self::MixingItUp,
        Self::StayTuned,
        Self::DialedIn,
    ];

    /// Stable identifier used for cross-fade keys and caching.
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::KinoIsCooking => "kino_is_cooking",
            Self::LetKinoCook => "let_kino_cook",
            Self::InTheLab => "in_the_lab",
            Self::LockedIn => "locked_in",
            Self::CookingItUp => "cooking_it_up",
            Self::InTheKitchen => "in_the_kitchen",
            Self::WorkingOnIt => "working_on_it",
            Self::OnTheEdit => "on_the_edit",
            Self::CuttingItUp => "cutting_it_up",
            Self::MakingItHit => "making_it_hit",
            Self::HoldOn => "hold_on",
            Self::WatchThis => "watch_this",
            Self::WaitForIt => "wait_for_it",
            Self::GettingToWork => "getting_to_work",
            Self::PuttingItTogether => "putting_it_together",
            Self::InTheZone => "in_the_zone",
            Self::BuildingNow => "building_now",
            Self::MixingItUp => "mixing_it_up",
            Self::StayTuned => "stay_tuned",
            Self::DialedIn => "dialed_in",
        }
    }

    /// Plain accessible text describing this animated 2D vector wordmark.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::KinoIsCooking => "kino is cooking",
            Self::LetKinoCook => "let kino cook",
            Self::InTheLab => "in the lab",
            Self::LockedIn => "locked in",
            Self::CookingItUp => "cooking it up",
            Self::InTheKitchen => "in the kitchen",
            Self::WorkingOnIt => "working on it",
            Self::OnTheEdit => "ON THE EDIT",
            Self::CuttingItUp => "cutting it up",
            Self::MakingItHit => "MAKING IT HIT",
            Self::HoldOn => "hold on",
            Self::WatchThis => "WATCH THIS",
            Self::WaitForIt => "WAIT FOR IT",
            Self::GettingToWork => "GETTING TO WORK",
            Self::PuttingItTogether => "putting it together",
            Self::InTheZone => "IN THE ZONE",
            Self::BuildingNow => "BUILDING NOW",
            Self::MixingItUp => "MIXING IT UP",
            Self::StayTuned => "stay tuned",
            Self::DialedIn => "DIALED IN",
        }
    }

    /// Bespoke anime motion choreography paired with this artwork's geometry.
    pub(crate) fn choreography(self) -> MotionChoreography {
        match self {
            Self::KinoIsCooking | Self::GettingToWork => MotionChoreography::KatanaSlice,
            Self::LetKinoCook | Self::InTheZone => MotionChoreography::SumiBrushDraw,
            Self::LockedIn | Self::WorkingOnIt | Self::StayTuned => {
                MotionChoreography::CelPlateSnap
            }
            Self::OnTheEdit | Self::PuttingItTogether => MotionChoreography::SlitScanPulse,
            Self::CookingItUp | Self::MakingItHit | Self::WaitForIt => {
                MotionChoreography::SpliceCascade
            }
            Self::BuildingNow | Self::DialedIn | Self::InTheKitchen => {
                MotionChoreography::OrigamiUnfold
            }
            Self::CuttingItUp | Self::WatchThis => MotionChoreography::CollageStamp,
            Self::HoldOn | Self::MixingItUp | Self::InTheLab => MotionChoreography::BladeGlintSheen,
        }
    }

    /// Embedded pure-`<path>` 2D vector SVG asset.
    fn template_svg(self) -> &'static str {
        match self {
            Self::KinoIsCooking => include_str!("../assets/stage-wordmarks/kino_is_cooking.svg"),
            Self::LetKinoCook => include_str!("../assets/stage-wordmarks/let_kino_cook.svg"),
            Self::InTheLab => include_str!("../assets/stage-wordmarks/in_the_lab.svg"),
            Self::LockedIn => include_str!("../assets/stage-wordmarks/locked_in.svg"),
            Self::CookingItUp => include_str!("../assets/stage-wordmarks/cooking_it_up.svg"),
            Self::InTheKitchen => include_str!("../assets/stage-wordmarks/in_the_kitchen.svg"),
            Self::WorkingOnIt => include_str!("../assets/stage-wordmarks/working_on_it.svg"),
            Self::OnTheEdit => include_str!("../assets/stage-wordmarks/on_the_edit.svg"),
            Self::CuttingItUp => include_str!("../assets/stage-wordmarks/cutting_it_up.svg"),
            Self::MakingItHit => include_str!("../assets/stage-wordmarks/making_it_hit.svg"),
            Self::HoldOn => include_str!("../assets/stage-wordmarks/hold_on.svg"),
            Self::WatchThis => include_str!("../assets/stage-wordmarks/watch_this.svg"),
            Self::WaitForIt => include_str!("../assets/stage-wordmarks/wait_for_it.svg"),
            Self::GettingToWork => include_str!("../assets/stage-wordmarks/getting_to_work.svg"),
            Self::PuttingItTogether => {
                include_str!("../assets/stage-wordmarks/putting_it_together.svg")
            }
            Self::InTheZone => include_str!("../assets/stage-wordmarks/in_the_zone.svg"),
            Self::BuildingNow => include_str!("../assets/stage-wordmarks/building_now.svg"),
            Self::MixingItUp => include_str!("../assets/stage-wordmarks/mixing_it_up.svg"),
            Self::StayTuned => include_str!("../assets/stage-wordmarks/stay_tuned.svg"),
            Self::DialedIn => include_str!("../assets/stage-wordmarks/dialed_in.svg"),
        }
    }

    /// Pseudorandomly selects one stable bespoke wordmark for a project seed using SplitMix64.
    /// There is intentionally no manual cycle button.
    pub(crate) fn for_project(seed: u64) -> Self {
        let mut z = seed.wrapping_add(0x9e3779b97f4a7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^= z >> 31;
        Self::ALL[(z as usize) % Self::ALL.len()]
    }
}

/// Deterministic FNV-1a hash used to assign one pseudorandom wordmark per project ID.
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PathRole {
    PrimaryInk,
    SecondaryPlate,
    DarkCutout,
    AccentColor,
}

#[derive(Clone, Copy, Debug)]
struct RgbaColor {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

impl RgbaColor {
    fn from_usvg(c: usvg::Color, opacity: f32) -> Self {
        Self {
            r: f32::from(c.red) / 255.0,
            g: f32::from(c.green) / 255.0,
            b: f32::from(c.blue) / 255.0,
            a: opacity.clamp(0.0, 1.0),
        }
    }

    fn luma(self) -> f32 {
        0.2126 * self.r + 0.7152 * self.g + 0.0722 * self.b
    }

    fn sat(self) -> f32 {
        let max_c = self.r.max(self.g).max(self.b);
        let min_c = self.r.min(self.g).min(self.b);
        if max_c <= 0.001 {
            0.0
        } else {
            (max_c - min_c) / max_c
        }
    }

    fn role(self) -> PathRole {
        let lum = self.luma();
        let sat = self.sat();
        if lum < 0.16 && sat < 0.30 {
            PathRole::DarkCutout
        } else if lum >= 0.76 && sat < 0.18 {
            PathRole::PrimaryInk
        } else if (0.30..0.78).contains(&lum) && sat < 0.24 {
            PathRole::SecondaryPlate
        } else {
            PathRole::AccentColor
        }
    }

    fn to_hsla(self, alpha_mul: f32) -> Hsla {
        Rgba {
            r: self.r.clamp(0.0, 1.0),
            g: self.g.clamp(0.0, 1.0),
            b: self.b.clamp(0.0, 1.0),
            a: (self.a * alpha_mul).clamp(0.0, 1.0),
        }
        .into()
    }
}

#[derive(Clone, Debug)]
struct VectorPath {
    segments: Vec<PathSeg>,
    seg_lengths: Vec<f32>,
    total_len: f32,
    fill: Option<RgbaColor>,
    fill_rule: FillRule,
    stroke: Option<(RgbaColor, f32, LineCap, LineJoin)>,
    role: PathRole,
    cx: f32,
    cy: f32,
    area: f32,
    u_x: f32,
    u_y: f32,
    cluster_idx: usize,
    band_idx: usize,
    above_diagonal: bool,
    is_shard: bool,
    index: usize,
}

#[derive(Clone, Debug)]
struct ParsedWordmark {
    view_w: f32,
    view_h: f32,
    content_min_x: f32,
    content_max_x: f32,
    content_cx: f32,
    content_cy: f32,
    has_dark_ink: bool,
    paths: Vec<VectorPath>,
}

struct CachedParsedWordmark {
    wordmark: StageWordmark,
    parsed: Arc<ParsedWordmark>,
}

thread_local! {
    static PARSED_CACHE: RefCell<VecDeque<CachedParsedWordmark>> =
        const { RefCell::new(VecDeque::new()) };
}

fn dist2(ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    (bx - ax).hypot(by - ay)
}

fn extract_usvg_paint(paint: &usvg::Paint, opacity: f32) -> Option<RgbaColor> {
    match paint {
        usvg::Paint::Color(c) => Some(RgbaColor::from_usvg(*c, opacity)),
        usvg::Paint::LinearGradient(lg) => lg
            .stops()
            .first()
            .map(|s| RgbaColor::from_usvg(s.color(), opacity * s.opacity().get())),
        usvg::Paint::RadialGradient(rg) => rg
            .stops()
            .first()
            .map(|s| RgbaColor::from_usvg(s.color(), opacity * s.opacity().get())),
        usvg::Paint::Pattern(_) => None,
    }
}

fn build_vector_path(path: &usvg::Path, index: usize) -> Option<VectorPath> {
    let t = path.abs_transform();
    let map_pt = |pt: usvg::tiny_skia_path::Point| -> (f32, f32) {
        (
            t.sx * pt.x + t.kx * pt.y + t.tx,
            t.ky * pt.x + t.sy * pt.y + t.ty,
        )
    };

    let mut segments = Vec::new();
    let mut seg_lengths = Vec::new();
    let mut total_len = 0.0_f32;
    let mut cur = (0.0_f32, 0.0_f32);
    let mut start = (0.0_f32, 0.0_f32);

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
                seg_lengths.push(0.0);
                cur = pt;
                start = pt;
                include_pt(pt);
            }
            usvg::tiny_skia_path::PathSegment::LineTo(p) => {
                let pt = map_pt(p);
                let l = dist2(cur.0, cur.1, pt.0, pt.1);
                segments.push(PathSeg::LineTo(pt.0, pt.1));
                seg_lengths.push(l);
                total_len += l;
                cur = pt;
                include_pt(pt);
            }
            usvg::tiny_skia_path::PathSegment::QuadTo(c, p) => {
                let cp = map_pt(c);
                let pt = map_pt(p);
                let l = 0.5
                    * (dist2(cur.0, cur.1, pt.0, pt.1)
                        + dist2(cur.0, cur.1, cp.0, cp.1)
                        + dist2(cp.0, cp.1, pt.0, pt.1));
                segments.push(PathSeg::QuadTo(cp.0, cp.1, pt.0, pt.1));
                seg_lengths.push(l);
                total_len += l;
                cur = pt;
                include_pt(cp);
                include_pt(pt);
            }
            usvg::tiny_skia_path::PathSegment::CubicTo(c1, c2, p) => {
                let p1 = map_pt(c1);
                let p2 = map_pt(c2);
                let pt = map_pt(p);
                let hull = dist2(cur.0, cur.1, p1.0, p1.1)
                    + dist2(p1.0, p1.1, p2.0, p2.1)
                    + dist2(p2.0, p2.1, pt.0, pt.1);
                let chord = dist2(cur.0, cur.1, pt.0, pt.1);
                let l = 0.5 * (hull + chord);
                segments.push(PathSeg::CubicTo(p1.0, p1.1, p2.0, p2.1, pt.0, pt.1));
                seg_lengths.push(l);
                total_len += l;
                cur = pt;
                include_pt(p1);
                include_pt(p2);
                include_pt(pt);
            }
            usvg::tiny_skia_path::PathSegment::Close => {
                let l = dist2(cur.0, cur.1, start.0, start.1);
                segments.push(PathSeg::Close);
                seg_lengths.push(l);
                total_len += l;
                cur = start;
            }
        }
    }

    if segments.is_empty() || !min_x.is_finite() || !min_y.is_finite() {
        return None;
    }

    let fill = path.fill().and_then(|f| {
        let col = extract_usvg_paint(f.paint(), f.opacity().get())?;
        let rule = match f.rule() {
            usvg::FillRule::EvenOdd => FillRule::EvenOdd,
            usvg::FillRule::NonZero => FillRule::NonZero,
        };
        Some((col, rule))
    });

    let stroke = path.stroke().and_then(|s| {
        let col = extract_usvg_paint(s.paint(), s.opacity().get())?;
        let cap = match s.linecap() {
            usvg::LineCap::Butt => LineCap::Butt,
            usvg::LineCap::Round => LineCap::Round,
            usvg::LineCap::Square => LineCap::Square,
        };
        let join = match s.linejoin() {
            usvg::LineJoin::Miter | usvg::LineJoin::MiterClip => LineJoin::Miter,
            usvg::LineJoin::Round => LineJoin::Round,
            usvg::LineJoin::Bevel => LineJoin::Bevel,
        };
        Some((col, s.width().get().max(0.5), cap, join))
    });

    let (fill_col, fill_rule) = match fill {
        Some((c, r)) => (Some(c), r),
        None => (None, FillRule::NonZero),
    };

    let role = fill_col
        .or_else(|| stroke.map(|s| s.0))
        .map(RgbaColor::role)
        .unwrap_or(PathRole::PrimaryInk);

    let w = (max_x - min_x).max(0.0);
    let h = (max_y - min_y).max(0.0);

    Some(VectorPath {
        segments,
        seg_lengths,
        total_len: total_len.max(1.0),
        fill: fill_col,
        fill_rule,
        stroke,
        role,
        cx: (min_x + max_x) * 0.5,
        cy: (min_y + max_y) * 0.5,
        area: w * h,
        u_x: 0.5,
        u_y: 0.5,
        cluster_idx: 0,
        band_idx: 0,
        above_diagonal: true,
        is_shard: false,
        index,
    })
}

fn collect_paths(nodes: &[usvg::Node], out: &mut Vec<VectorPath>) {
    for node in nodes {
        match node {
            usvg::Node::Group(g) => collect_paths(g.children(), out),
            usvg::Node::Path(p) => {
                if let Some(vp) = build_vector_path(p, out.len()) {
                    out.push(vp);
                }
            }
            usvg::Node::Text(t) => collect_paths(t.flattened().children(), out),
            usvg::Node::Image(_) => {}
        }
    }
}

fn parse_svg_wordmark(svg: &str) -> Option<ParsedWordmark> {
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).ok()?;
    let view_w = tree.size().width().max(1.0);
    let view_h = tree.size().height().max(1.0);

    let mut paths = Vec::new();
    collect_paths(tree.root().children(), &mut paths);
    if paths.is_empty() {
        return None;
    }

    let mut c_min_x = f32::INFINITY;
    let mut c_min_y = f32::INFINITY;
    let mut c_max_x = f32::NEG_INFINITY;
    let mut c_max_y = f32::NEG_INFINITY;
    let mut has_dark_ink = false;
    for vp in &paths {
        if vp.role == PathRole::DarkCutout {
            has_dark_ink = true;
        }
        for &seg in &vp.segments {
            let check = |x: f32,
                         y: f32,
                         min_x: &mut f32,
                         min_y: &mut f32,
                         max_x: &mut f32,
                         max_y: &mut f32| {
                *min_x = (*min_x).min(x);
                *min_y = (*min_y).min(y);
                *max_x = (*max_x).max(x);
                *max_y = (*max_y).max(y);
            };
            match seg {
                PathSeg::MoveTo(x, y) | PathSeg::LineTo(x, y) => {
                    check(x, y, &mut c_min_x, &mut c_min_y, &mut c_max_x, &mut c_max_y);
                }
                PathSeg::QuadTo(cx, cy, x, y) => {
                    check(
                        cx,
                        cy,
                        &mut c_min_x,
                        &mut c_min_y,
                        &mut c_max_x,
                        &mut c_max_y,
                    );
                    check(x, y, &mut c_min_x, &mut c_min_y, &mut c_max_x, &mut c_max_y);
                }
                PathSeg::CubicTo(c1x, c1y, c2x, c2y, x, y) => {
                    check(
                        c1x,
                        c1y,
                        &mut c_min_x,
                        &mut c_min_y,
                        &mut c_max_x,
                        &mut c_max_y,
                    );
                    check(
                        c2x,
                        c2y,
                        &mut c_min_x,
                        &mut c_min_y,
                        &mut c_max_x,
                        &mut c_max_y,
                    );
                    check(x, y, &mut c_min_x, &mut c_min_y, &mut c_max_x, &mut c_max_y);
                }
                PathSeg::Close => {}
            }
        }
    }

    let cw = (c_max_x - c_min_x).max(1.0);
    let ch = (c_max_y - c_min_y).max(1.0);
    let content_cx = (c_min_x + c_max_x) * 0.5;
    let content_cy = (c_min_y + c_max_y) * 0.5;
    let content_area = (cw * ch).max(1.0);
    let slope = SLASH_ANGLE_RAD.tan();

    for vp in &mut paths {
        vp.u_x = ((vp.cx - c_min_x) / cw).clamp(0.0, 1.0);
        vp.u_y = ((vp.cy - c_min_y) / ch).clamp(0.0, 1.0);
        vp.cluster_idx = ((vp.u_x * CLUSTER_COUNT as f32).floor() as usize).min(CLUSTER_COUNT - 1);
        vp.band_idx = ((vp.u_y * SLIT_BANDS as f32).floor() as usize).min(SLIT_BANDS - 1);
        let seam_y = content_cy + (vp.cx - content_cx) * slope;
        vp.above_diagonal = vp.cy < seam_y;
        vp.is_shard = vp.area < content_area * 0.018;
    }

    Some(ParsedWordmark {
        view_w,
        view_h,
        content_min_x: c_min_x,
        content_max_x: c_max_x,
        content_cx,
        content_cy,
        has_dark_ink,
        paths,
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

/// Maps authored SVG color tokens onto crisp high-contrast inks for both Dark (`#08090c`) and
/// Light (`#eceae4`) crafting stages while preserving each artwork's exact spot hues.
fn resolve_ink(color: RgbaColor, role: PathRole, dark: bool, has_dark_ink: bool) -> RgbaColor {
    if dark {
        return match role {
            PathRole::DarkCutout => RgbaColor {
                r: 0.035,
                g: 0.039,
                b: 0.051,
                a: color.a,
            },
            _ => color,
        };
    }

    // In Light mode, comic-inked SVGs (e.g. `in_the_lab` with black outlines & halftone lines)
    // keep crisp paper fills paired with deep obsidian ink outlines.
    if has_dark_ink {
        return match role {
            PathRole::PrimaryInk => RgbaColor {
                r: 0.97,
                g: 0.96,
                b: 0.93,
                a: color.a,
            },
            PathRole::DarkCutout => RgbaColor {
                r: 0.07,
                g: 0.08,
                b: 0.11,
                a: color.a,
            },
            PathRole::SecondaryPlate => RgbaColor {
                r: 0.30,
                g: 0.34,
                b: 0.40,
                a: color.a,
            },
            PathRole::AccentColor => darken_for_light(color),
        };
    }

    match role {
        PathRole::PrimaryInk => RgbaColor {
            r: 0.07,
            g: 0.08,
            b: 0.11,
            a: color.a,
        },
        PathRole::SecondaryPlate => RgbaColor {
            r: 0.33,
            g: 0.37,
            b: 0.44,
            a: color.a,
        },
        PathRole::DarkCutout => RgbaColor {
            r: 0.925,
            g: 0.918,
            b: 0.894,
            a: color.a,
        },
        PathRole::AccentColor => darken_for_light(color),
    }
}

fn darken_for_light(c: RgbaColor) -> RgbaColor {
    let lum = c.luma();
    if lum > 0.66 {
        let f = 0.62;
        RgbaColor {
            r: (c.r * f).clamp(0.0, 1.0),
            g: (c.g * f).clamp(0.0, 1.0),
            b: (c.b * f).clamp(0.0, 1.0),
            a: c.a,
        }
    } else if lum > 0.50 {
        let f = 0.82;
        RgbaColor {
            r: (c.r * f).clamp(0.0, 1.0),
            g: (c.g * f).clamp(0.0, 1.0),
            b: (c.b * f).clamp(0.0, 1.0),
            a: c.a,
        }
    } else {
        c
    }
}

#[inline]
fn cel_step(t: f32, fps: f32) -> f32 {
    (t * fps).floor() / fps
}

#[inline]
fn hash_f32(seed: u32) -> f32 {
    let mut x = seed;
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846ca68b);
    x ^= x >> 16;
    (x as f32 / u32::MAX as f32) * 2.0 - 1.0
}

#[inline]
fn expo_out(t: f32) -> f32 {
    let u = t.clamp(0.0, 1.0);
    if u >= 0.999 {
        1.0
    } else {
        1.0 - 2.0_f32.powf(-10.0 * u)
    }
}

#[inline]
fn back_out(t: f32) -> f32 {
    let u = t.clamp(0.0, 1.0);
    let c1 = 1.70158_f32;
    let c3 = c1 + 1.0;
    1.0 + c3 * (u - 1.0).powi(3) + c1 * (u - 1.0).powi(2)
}

#[inline]
fn pulse_hit(phase: f32, center: f32, width: f32) -> f32 {
    let mut d = phase - center;
    if d < 0.0 {
        d += 1.0;
    }
    if d > 0.5 {
        d -= 1.0;
    }
    let norm = d / width;
    if norm.abs() >= 1.0 {
        0.0
    } else {
        (1.0 - norm * norm).max(0.0)
    }
}

/// Per-path 2D affine & trim transformation produced by a motion choreography at time `t`.
#[derive(Clone, Copy, Debug)]
struct PathMotion {
    dx: f32,
    dy: f32,
    scale_x: f32,
    scale_y: f32,
    skew_x: f32,
    rot: f32,
    alpha: f32,
    trim: f32,
    boil_amp: f32,
    boil_frame: u32,
    /// Optional bright accent flash multiplier (`1.0` = normal, `>1.0` = cel flash tint).
    flash: f32,
}

impl Default for PathMotion {
    fn default() -> Self {
        Self {
            dx: 0.0,
            dy: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
            skew_x: 0.0,
            rot: 0.0,
            alpha: 1.0,
            trim: 1.0,
            boil_amp: 0.0,
            boil_frame: 0,
            flash: 0.0,
        }
    }
}

fn compute_path_transform(
    choreo: MotionChoreography,
    vp: &VectorPath,
    time_secs: f32,
    px_norm: f32,
    py_norm: f32,
    reduce_motion: bool,
) -> PathMotion {
    if reduce_motion {
        return PathMotion::default();
    }

    let t = time_secs.max(0.0);
    let ent = (t / ENTRANCE_SECS).clamp(0.0, 1.0);
    let loop_phase = (t / CHOREO_LOOP_SECS).rem_euclid(1.0);
    let (slash_cx, slash_sy) = SLASH_ANGLE_RAD.sin_cos(); // (sin, cos)
    let blade_dx = slash_sy;
    let blade_dy = slash_cx;

    let mut m = PathMotion::default();
    let cluster_delay = (vp.cluster_idx as f32) * 0.055;
    let stag_ent = ((t - cluster_delay) / (ENTRANCE_SECS * 0.72)).clamp(0.0, 1.0);

    match choreo {
        MotionChoreography::KatanaSlice => {
            let t18 = cel_step(t, 18.0);
            let ent_slide = 1.0 - expo_out(ent);
            let p_loop = (t18 / CHOREO_LOOP_SECS).rem_euclid(1.0);
            let hit_a = pulse_hit(p_loop, 0.24, 0.075);
            let hit_b = pulse_hit(p_loop, 0.68, 0.065);
            let recoil = (hit_a - hit_b * 0.65) * 9.5;
            let sign = if vp.above_diagonal { 1.0 } else { -1.0 };

            let slice_dist = sign * (ent_slide * 38.0 + recoil);
            m.dx = blade_dx * slice_dist + px_norm * if vp.above_diagonal { 3.5 } else { -2.5 };
            m.dy = blade_dy * slice_dist + py_norm * 1.8;

            if vp.role == PathRole::AccentColor {
                let burst =
                    ent_slide * 20.0 + (hit_a + hit_b) * if vp.is_shard { 6.5 } else { 2.8 };
                let dir_x = if vp.u_x >= 0.5 { 1.0 } else { -1.0 };
                m.dx += blade_dx * dir_x * burst;
                m.dy += blade_dy * dir_x * burst;
                let s = 1.0 + (hit_a + hit_b) * if vp.is_shard { 0.24 } else { 0.08 };
                m.scale_x = s;
                m.scale_y = s;
                m.rot = sign * (hit_a * 0.11 - hit_b * 0.07);
                m.flash = hit_a * 0.40;
            }
        }
        MotionChoreography::SumiBrushDraw => {
            let t12 = cel_step(t, 12.0);
            let frame12 = (t12 * 12.0).floor() as u32;
            let draw_t = ((t - vp.cluster_idx as f32 * 0.055) / 0.42).clamp(0.0, 1.0);
            m.trim = expo_out(draw_t);
            m.boil_amp = 0.85;
            m.boil_frame = frame12;

            if vp.role == PathRole::AccentColor {
                let stamp_t = ((t - 0.16) / 0.30).clamp(0.0, 1.0);
                let s_ent = if stamp_t < 1.0 {
                    1.34 - 0.34 * back_out(stamp_t)
                } else {
                    1.0
                };
                let p_loop = (t12 / CHOREO_LOOP_SECS).rem_euclid(1.0);
                let slash_hit = pulse_hit(p_loop, 0.42, 0.085);
                if slash_hit > 0.01 {
                    m.flash = slash_hit * 0.50;
                    m.dx += blade_dx * slash_hit * 5.0;
                    m.dy += blade_dy * slash_hit * 5.0;
                }
                m.scale_x = s_ent + slash_hit * 0.06;
                m.scale_y = s_ent + slash_hit * 0.06;
                m.alpha = expo_out(stamp_t);
            }
            m.dx += px_norm * 2.2;
            m.dy += py_norm * 1.6;
        }
        MotionChoreography::CelPlateSnap => {
            let t16 = cel_step(t, 16.0);
            let p_loop = (t16 / CHOREO_LOOP_SECS).rem_euclid(1.0);
            let kick = pulse_hit(p_loop, 0.18, 0.06) - pulse_hit(p_loop, 0.56, 0.055) * 0.85
                + pulse_hit(p_loop, 0.82, 0.045) * 0.65;
            let ent_off = 1.0 - back_out(stag_ent);

            match vp.role {
                PathRole::PrimaryInk => {
                    m.dx = ent_off * -18.0 + px_norm * 1.6;
                    m.dy = ent_off * 10.0 + py_norm * 1.0;
                    m.scale_x = 1.0 + kick.abs() * 0.025;
                    m.scale_y = 1.0 + kick.abs() * 0.025;
                }
                PathRole::AccentColor | PathRole::SecondaryPlate => {
                    let sign = if vp.index.is_multiple_of(2) {
                        1.0
                    } else {
                        -1.0
                    };
                    m.dx = sign * (ent_off * 24.0 + kick * 6.5) - px_norm * 4.0 * sign;
                    m.dy = -sign * (ent_off * 14.0 + kick * 3.8) - py_norm * 2.4 * sign;
                    if vp.is_shard {
                        let pop = (t16 * 3.2 + vp.index as f32 * 0.9).sin();
                        let s = 1.0
                            + if pop > 0.65 {
                                0.35
                            } else if pop < -0.7 {
                                -0.22
                            } else {
                                0.0
                            };
                        m.scale_x = s;
                        m.scale_y = s;
                        m.rot = (cel_step(t, 8.0) * 0.8).floor() * 0.785 * sign;
                        m.flash = if pop > 0.72 { 0.4 } else { 0.0 };
                    }
                }
                PathRole::DarkCutout => {
                    m.dx = px_norm * 1.6;
                    m.dy = py_norm * 1.0;
                }
            }
        }
        MotionChoreography::SlitScanPulse => {
            let t20 = cel_step(t, 20.0);
            let dir = if vp.band_idx.is_multiple_of(2) {
                1.0
            } else {
                -1.0
            };
            let band_delay = (vp.band_idx as f32) * 0.025;
            let b_ent = ((t - band_delay) / (ENTRANCE_SECS * 0.68)).clamp(0.0, 1.0);
            let slide_in = (1.0 - expo_out(b_ent)) * 28.0 * dir;
            let p_loop = (t20 / CHOREO_LOOP_SECS).rem_euclid(1.0);
            let beat = pulse_hit(p_loop, 0.25, 0.12) + pulse_hit(p_loop, 0.68, 0.10);

            // Rigid per-band horizontal shift keeps every horizontal slice razor-sharp (zero
            // intra-polygon warping or wavy bending).
            let band_wave = (vp.band_idx as f32 * 0.9 - t20 * TAU * 0.85).sin();
            let band_kick = if band_wave.abs() > 0.58 {
                band_wave.signum() * (band_wave.abs() - 0.58) * (7.0 + beat * 9.0)
            } else {
                0.0
            };

            m.dx = slide_in + band_kick + px_norm * (1.2 + vp.band_idx as f32 * 0.3);
            m.dy = py_norm * 1.2;
            if vp.role == PathRole::AccentColor {
                let b_wave = ((vp.u_y - (1.0 - p_loop * 2.0).rem_euclid(1.0)) * 5.0).abs();
                m.flash = (1.0 - b_wave).max(0.0) * 0.55;
                m.scale_y = 1.0 + beat * 0.06;
            }
        }
        MotionChoreography::SpliceCascade => {
            let t16 = cel_step(t, 16.0);
            let p_loop = (t16 / CHOREO_LOOP_SECS).rem_euclid(1.0);
            let drop_ent = 1.0 - back_out(stag_ent);
            let col_sign = if vp.cluster_idx.is_multiple_of(2) {
                1.0
            } else {
                -1.0
            };
            let step_wave = pulse_hit(p_loop, (vp.cluster_idx as f32 * 0.11 + 0.15) % 1.0, 0.09);

            m.dx = px_norm * 2.0;
            m.dy = drop_ent * -34.0 + col_sign * step_wave * 7.5 + py_norm * 1.4;
            m.scale_y = 1.0 + drop_ent.abs() * 0.28 + step_wave * 0.06;
            m.scale_x = 1.0 - step_wave * 0.03;

            if vp.role == PathRole::AccentColor {
                let accent_kick = pulse_hit(p_loop, 0.48, 0.07) - pulse_hit(p_loop, 0.85, 0.06);
                m.dx += accent_kick * 10.5;
                m.flash = accent_kick.abs() * 0.42;
            }
        }
        MotionChoreography::OrigamiUnfold => {
            let t20 = cel_step(t, 20.0);
            let fold_ent = back_out(stag_ent);
            let p_loop = (t20 / CHOREO_LOOP_SECS).rem_euclid(1.0);
            let ripple_pos = p_loop * 1.5 - 0.25;
            let dist = (vp.u_x * 0.72 + vp.u_y * 0.28 - ripple_pos).abs();
            let fold = (1.0 - (dist / 0.16)).clamp(0.0, 1.0);

            m.scale_x = (0.14 + 0.86 * fold_ent).max(0.1) * (1.0 - fold * 0.08);
            m.skew_x = (1.0 - fold_ent)
                * 0.42
                * if vp.index.is_multiple_of(2) {
                    1.0
                } else {
                    -1.0
                }
                + fold
                    * 0.14
                    * if vp.cluster_idx.is_multiple_of(2) {
                        1.0
                    } else {
                        -1.0
                    };
            m.dx = px_norm
                * (1.8
                    + if vp.role == PathRole::AccentColor {
                        1.6
                    } else {
                        0.0
                    });
            m.dy = -fold * 3.8 + py_norm * 1.2;
            if vp.role == PathRole::AccentColor {
                m.flash = fold * 0.45;
            }
        }
        MotionChoreography::CollageStamp => {
            let t12 = cel_step(t, 12.0);
            let p_loop = (t12 / CHOREO_LOOP_SECS).rem_euclid(1.0);
            let s_ent = if stag_ent < 1.0 {
                1.48 - 0.48 * back_out(stag_ent)
            } else {
                1.0
            };
            let beat_slot = (vp.cluster_idx as f32 * 0.14 + 0.12) % 1.0;
            let stamp = pulse_hit(p_loop, beat_slot, 0.075);
            let sign = if vp.index.is_multiple_of(2) {
                1.0
            } else {
                -1.0
            };

            m.scale_x = s_ent + stamp * 0.08;
            m.scale_y = s_ent + stamp * 0.08;
            m.rot = (1.0 - expo_out(stag_ent)) * 0.14 * sign + stamp * 0.045 * sign;
            m.dx = if vp.role == PathRole::AccentColor {
                stamp * 8.0 * blade_dx + px_norm * 3.2
            } else {
                px_norm * 1.8
            };
            m.dy = if vp.role == PathRole::AccentColor {
                stamp * 5.0 * blade_dy + py_norm * 1.8
            } else {
                py_norm * 1.2
            };
            m.alpha = expo_out(stag_ent);
            m.flash = if vp.role == PathRole::AccentColor {
                stamp * 0.36
            } else {
                0.0
            };
        }
        MotionChoreography::BladeGlintSheen => {
            let t20 = cel_step(t, 20.0);
            let p_loop = (t20 / CHOREO_LOOP_SECS).rem_euclid(1.0);
            let wave_x = p_loop * 1.6 - 0.3;
            let dist = (vp.u_x * 0.8 + vp.u_y * 0.2 - wave_x).abs();
            let glint = (1.0 - dist / 0.16).clamp(0.0, 1.0);
            let ent_slide = 1.0 - expo_out(stag_ent);

            m.dx = ent_slide * 22.0 + px_norm * 2.2;
            m.dy = -glint * 3.2 + py_norm * 1.4;
            m.skew_x = ent_slide * -0.22 - glint * 0.11;
            m.scale_x = 1.0 + glint * 0.035;
            m.scale_y = 1.0 + glint * 0.035;
            m.flash = glint
                * if vp.role == PathRole::AccentColor {
                    0.55
                } else {
                    0.18
                };

            if vp.is_shard && vp.role == PathRole::AccentColor {
                let tw = pulse_hit(loop_phase, (vp.index as f32 * 0.19) % 1.0, 0.09);
                m.scale_x = 1.0 + tw * 0.42;
                m.scale_y = 1.0 + tw * 0.42;
                m.rot = tw * 0.785;
            }
        }
    }

    m
}

fn emit_trimmed_segments(
    pb: &mut PathBuilder,
    vp: &VectorPath,
    trim: f32,
    map_pt: impl Fn(f32, f32) -> Point<Pixels>,
) {
    let full = trim >= 0.995;
    let budget = vp.total_len * trim.clamp(0.0, 1.0);
    let mut used = 0.0_f32;
    let mut cur = (0.0_f32, 0.0_f32);

    for (i, &seg) in vp.segments.iter().enumerate() {
        let seg_len = vp.seg_lengths[i];
        match seg {
            PathSeg::MoveTo(x, y) => {
                if !full && used >= budget && i > 0 {
                    break;
                }
                pb.move_to(map_pt(x, y));
                cur = (x, y);
            }
            PathSeg::LineTo(x, y) => {
                if full || used + seg_len <= budget {
                    pb.line_to(map_pt(x, y));
                    used += seg_len;
                    cur = (x, y);
                } else {
                    let rem = ((budget - used) / seg_len.max(0.001)).clamp(0.0, 1.0);
                    let ex = cur.0 + (x - cur.0) * rem;
                    let ey = cur.1 + (y - cur.1) * rem;
                    pb.line_to(map_pt(ex, ey));
                    break;
                }
            }
            PathSeg::QuadTo(cx, cy, x, y) => {
                if full || used + seg_len <= budget {
                    pb.curve_to(map_pt(x, y), map_pt(cx, cy));
                    used += seg_len;
                    cur = (x, y);
                } else {
                    // De Casteljau split for quadratic curve at parameter `u`.
                    let u = ((budget - used) / seg_len.max(0.001)).clamp(0.0, 1.0);
                    let q0x = cur.0 + (cx - cur.0) * u;
                    let q0y = cur.1 + (cy - cur.1) * u;
                    let q1x = cx + (x - cx) * u;
                    let q1y = cy + (y - cy) * u;
                    let ex = q0x + (q1x - q0x) * u;
                    let ey = q0y + (q1y - q0y) * u;
                    pb.curve_to(map_pt(ex, ey), map_pt(q0x, q0y));
                    break;
                }
            }
            PathSeg::CubicTo(c1x, c1y, c2x, c2y, x, y) => {
                if full || used + seg_len <= budget {
                    pb.cubic_bezier_to(map_pt(x, y), map_pt(c1x, c1y), map_pt(c2x, c2y));
                    used += seg_len;
                    cur = (x, y);
                } else {
                    // De Casteljau split for cubic curve at parameter `u`.
                    let u = ((budget - used) / seg_len.max(0.001)).clamp(0.0, 1.0);
                    let p01x = cur.0 + (c1x - cur.0) * u;
                    let p01y = cur.1 + (c1y - cur.1) * u;
                    let p12x = c1x + (c2x - c1x) * u;
                    let p12y = c1y + (c2y - c1y) * u;
                    let p23x = c2x + (x - c2x) * u;
                    let p23y = c2y + (y - c2y) * u;
                    let p012x = p01x + (p12x - p01x) * u;
                    let p012y = p01y + (p12y - p01y) * u;
                    let p123x = p12x + (p23x - p12x) * u;
                    let p123y = p12y + (p23y - p12y) * u;
                    let ex = p012x + (p123x - p012x) * u;
                    let ey = p012y + (p123y - p012y) * u;
                    pb.cubic_bezier_to(map_pt(ex, ey), map_pt(p01x, p01y), map_pt(p012x, p012y));
                    break;
                }
            }
            PathSeg::Close => {
                pb.close();
            }
        }
    }
}

#[inline]
fn apply_flash(c: RgbaColor, flash: f32, dark: bool) -> RgbaColor {
    if flash <= 0.001 {
        return c;
    }
    let u = flash.clamp(0.0, 1.0);
    let target = if dark { 1.0 } else { 0.96 };
    RgbaColor {
        r: c.r + (target - c.r) * u * 0.65,
        g: c.g + (target - c.g) * u * 0.65,
        b: c.b + (target - c.b) * u * 0.65,
        a: c.a,
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_animated_wordmark(
    wordmark: StageWordmark,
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

    let choreo = wordmark.choreography();

    for vp in &parsed.paths {
        let m = compute_path_transform(choreo, vp, t, px_n, py_n, reduce_motion);
        if m.alpha <= 0.015 {
            continue;
        }

        let (sin_r, cos_r) = m.rot.sin_cos();
        let pcx = vp.cx;
        let pcy = vp.cy;
        let boil_seed = (vp.index as u32)
            .wrapping_mul(2654435761)
            .wrapping_add(m.boil_frame.wrapping_mul(374761393));

        let map_pt = |x: f32, y: f32| -> Point<Pixels> {
            let mut lx = (x - pcx) * m.scale_x;
            let ly = (y - pcy) * m.scale_y;
            lx += ly * m.skew_x;

            let rx = lx * cos_r - ly * sin_r;
            let ry = lx * sin_r + ly * cos_r;
            let mut tx = pcx + rx + m.dx;
            let mut ty = pcy + ry + m.dy;

            if m.boil_amp > 0.01 {
                let vh = ((x * 13.7 + y * 29.3) as u32).wrapping_add(boil_seed);
                tx += hash_f32(vh) * m.boil_amp;
                ty += hash_f32(vh.wrapping_add(17)) * m.boil_amp;
            }

            point(px(ox + tx * scale), px(oy + ty * scale))
        };

        if let Some(raw_fill) = vp.fill {
            let resolved = apply_flash(
                resolve_ink(raw_fill, vp.role, dark, parsed.has_dark_ink),
                m.flash,
                dark,
            );
            // When trimming a closed compound polygon mid-draw-on (`SumiBrushDraw`), never fill
            // the half-cut contour (which would bridge back across letters as a blob). Trace the
            // crisp progressive stroke first, then cross-fade the full solid shape cleanly in.
            let fill_alpha = if m.trim >= 0.995 {
                m.alpha
            } else {
                m.alpha * ((m.trim - 0.72) / 0.28).clamp(0.0, 1.0)
            };
            if fill_alpha > 0.02 {
                let mut pb = PathBuilder::fill().with_style(PathStyle::Fill(FillOptions {
                    fill_rule: vp.fill_rule,
                }));
                emit_trimmed_segments(
                    &mut pb,
                    vp,
                    if m.trim >= 0.72 { 1.0 } else { m.trim },
                    map_pt,
                );
                if let Ok(path) = pb.build() {
                    window.paint_path(path, resolved.to_hsla(fill_alpha));
                }
            }
        }

        if let Some((raw_stroke, sw, cap, join)) = vp.stroke {
            let resolved = apply_flash(
                resolve_ink(raw_stroke, vp.role, dark, parsed.has_dark_ink),
                m.flash,
                dark,
            );
            let width = px((sw * scale).max(0.75));
            let mut pb = PathBuilder::stroke(width).with_style(PathStyle::Stroke(StrokeOptions {
                line_width: f32::from(width),
                line_cap: cap,
                line_join: join,
                miter_limit: 4.0,
            }));
            emit_trimmed_segments(&mut pb, vp, m.trim, map_pt);
            if let Ok(path) = pb.build() {
                window.paint_path(path, resolved.to_hsla(m.alpha));
            }
        } else if m.trim < 0.995 && vp.role != PathRole::DarkCutout {
            // Live progressive ink-stroke outline leading into the full filled glyph.
            if let Some(raw_fill) = vp.fill {
                let resolved = resolve_ink(raw_fill, vp.role, dark, parsed.has_dark_ink);
                let stroke_fade = (1.0 - ((m.trim - 0.80) / 0.20).clamp(0.0, 1.0)) * m.alpha;
                if stroke_fade > 0.02 {
                    let width = px((2.1 * scale).max(1.0));
                    let mut pb =
                        PathBuilder::stroke(width).with_style(PathStyle::Stroke(StrokeOptions {
                            line_width: f32::from(width),
                            line_cap: LineCap::Round,
                            line_join: LineJoin::Round,
                            miter_limit: 4.0,
                        }));
                    emit_trimmed_segments(&mut pb, vp, m.trim, map_pt);
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, resolved.to_hsla(stroke_fade));
                    }
                }
            }
        }
    }

    // Crisp 2-frame anime blade slash flash line right along the diagonal cut seam on KatanaSlice.
    if !reduce_motion && choreo == MotionChoreography::KatanaSlice {
        let loop_p = (cel_step(t, 24.0) / CHOREO_LOOP_SECS).rem_euclid(1.0);
        let ent_flash: f32 = if (0.04..0.16).contains(&t) { 1.0 } else { 0.0 };
        let loop_flash = pulse_hit(loop_p, 0.23, 0.025);
        let intensity = ent_flash.max(loop_flash);
        if intensity > 0.05 {
            let (sin_a, cos_a) = SLASH_ANGLE_RAD.sin_cos();
            let half_len = (parsed.content_max_x - parsed.content_min_x).max(120.0) * 0.62;
            let x0 = parsed.content_cx - cos_a * half_len;
            let y0 = parsed.content_cy - sin_a * half_len;
            let x1 = parsed.content_cx + cos_a * half_len;
            let y1 = parsed.content_cy + sin_a * half_len;
            let width = px((2.8 * intensity * scale).max(1.0));
            let mut pb = PathBuilder::stroke(width).with_style(PathStyle::Stroke(StrokeOptions {
                line_width: f32::from(width),
                line_cap: LineCap::Square,
                line_join: LineJoin::Miter,
                miter_limit: 4.0,
            }));
            pb.move_to(point(px(ox + x0 * scale), px(oy + y0 * scale)));
            pb.line_to(point(px(ox + x1 * scale), px(oy + y1 * scale)));
            if let Ok(line) = pb.build() {
                let blade_col = if dark {
                    RgbaColor {
                        r: 1.0,
                        g: 0.96,
                        b: 0.90,
                        a: intensity * 0.95,
                    }
                } else {
                    RgbaColor {
                        r: 0.90,
                        g: 0.24,
                        b: 0.12,
                        a: intensity * 0.90,
                    }
                };
                window.paint_path(line, blade_col.to_hsla(1.0));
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
                        wordmark,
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

/// Renders offscreen Metal GPU verification frames for multiple wordmarks, choreographies,
/// animation timestamps, and both Dark/Light themes. Used by `tests/headless_render.rs` when
/// `KINO_WORDMARK_QA_DIR` is set.
#[doc(hidden)]
pub fn capture_wordmark_qa_pngs(out_dir: &std::path::Path) {
    struct QaView {
        wm: StageWordmark,
        dark: bool,
        time_secs: f32,
    }
    impl Render for QaView {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let bg = if self.dark {
                crate::theme::hex(0x08090c)
            } else {
                crate::theme::hex(0xeceae4)
            };
            div()
                .size_full()
                .bg(bg)
                .flex()
                .items_center()
                .justify_center()
                .children(render_animated_wordmark(
                    self.wm,
                    560.0,
                    self.dark,
                    self.time_secs,
                    0.0,
                    0.0,
                    false,
                ))
        }
    }

    std::fs::create_dir_all(out_dir).expect("create wordmark qa dir");

    let shots = [
        (
            "kino-dark-t010.png",
            StageWordmark::KinoIsCooking,
            true,
            0.10,
        ),
        (
            "kino-dark-t130.png",
            StageWordmark::KinoIsCooking,
            true,
            1.30,
        ),
        (
            "kino-dark-t240.png",
            StageWordmark::KinoIsCooking,
            true,
            2.40,
        ),
        (
            "let-cook-dark-t022.png",
            StageWordmark::LetKinoCook,
            true,
            0.22,
        ),
        (
            "let-cook-dark-t180.png",
            StageWordmark::LetKinoCook,
            true,
            1.80,
        ),
        (
            "locked-in-dark-t120.png",
            StageWordmark::LockedIn,
            true,
            1.20,
        ),
        (
            "on-edit-dark-t018.png",
            StageWordmark::OnTheEdit,
            true,
            0.18,
        ),
        (
            "on-edit-dark-t140.png",
            StageWordmark::OnTheEdit,
            true,
            1.40,
        ),
        (
            "making-hit-dark-t150.png",
            StageWordmark::MakingItHit,
            true,
            1.50,
        ),
        (
            "dialed-in-dark-t140.png",
            StageWordmark::DialedIn,
            true,
            1.40,
        ),
        ("in-lab-dark-t120.png", StageWordmark::InTheLab, true, 1.20),
        (
            "kino-light-t240.png",
            StageWordmark::KinoIsCooking,
            false,
            2.40,
        ),
        (
            "locked-in-light-t120.png",
            StageWordmark::LockedIn,
            false,
            1.20,
        ),
        (
            "in-lab-light-t120.png",
            StageWordmark::InTheLab,
            false,
            1.20,
        ),
        (
            "making-hit-light-t150.png",
            StageWordmark::MakingItHit,
            false,
            1.50,
        ),
    ];

    for (file, wm, dark, t) in shots {
        let path = out_dir.join(file);
        crate::capture_headless_png(680.0, 340.0, &path, move |_fonts, _cx| QaView {
            wm,
            dark,
            time_secs: t,
        })
        .unwrap_or_else(|e| panic!("capture {file} failed: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_twenty_custom_svgs_parse_cache_and_render_in_both_themes() {
        assert_eq!(StageWordmark::ALL.len(), 20);
        for wm in StageWordmark::ALL {
            let first = get_or_parse_wordmark(wm)
                .unwrap_or_else(|| panic!("wordmark {} failed to parse", wm.key()));
            let second = get_or_parse_wordmark(wm)
                .unwrap_or_else(|| panic!("wordmark {} failed cache lookup", wm.key()));
            assert!(
                Arc::ptr_eq(&first, &second),
                "wordmark {} must be reused from cache",
                wm.key()
            );
            assert_eq!(first.view_w, 580.0);
            assert_eq!(first.view_h, 250.0);
            assert!(
                !first.paths.is_empty(),
                "wordmark {} must contain vector paths",
                wm.key()
            );
            for dark in [true, false] {
                for reduce_motion in [false, true] {
                    assert!(
                        render_animated_wordmark(wm, 520.0, dark, 1.35, 0.2, -0.15, reduce_motion)
                            .is_some(),
                        "wordmark {} failed to build canvas (dark={dark}, reduce_motion={reduce_motion})",
                        wm.key()
                    );
                }
            }
        }
    }

    #[test]
    fn pseudorandom_for_project_spreads_evenly_across_all_twenty_designs() {
        let mut seen = std::collections::HashSet::new();
        for idx in 0..200 {
            let seed = project_seed(&format!("project-{idx}"), "demo");
            seen.insert(StageWordmark::for_project(seed));
        }
        assert!(
            seen.len() >= 18,
            "expected >= 18 distinct wordmarks across 200 seeds, got {}",
            seen.len()
        );
        // Same project seed always picks the exact same wordmark deterministically.
        let s = project_seed("proj-fixed", "Trailer");
        assert_eq!(StageWordmark::for_project(s), StageWordmark::for_project(s));
    }

    #[test]
    fn choreographies_produce_real_path_motion_and_freeze_on_reduce_motion() {
        let samples = [
            StageWordmark::KinoIsCooking,
            StageWordmark::LetKinoCook,
            StageWordmark::LockedIn,
            StageWordmark::OnTheEdit,
            StageWordmark::MakingItHit,
            StageWordmark::DialedIn,
            StageWordmark::CuttingItUp,
            StageWordmark::HoldOn,
        ];
        for wm in samples {
            let parsed = get_or_parse_wordmark(wm).expect("parse sample");
            let choreo = wm.choreography();
            let vp = &parsed.paths[0];

            let still = compute_path_transform(choreo, vp, 1.3, 0.5, -0.3, true);
            assert_eq!(still.dx, 0.0);
            assert_eq!(still.dy, 0.0);
            assert_eq!(still.scale_x, 1.0);
            assert_eq!(still.rot, 0.0);
            assert_eq!(still.trim, 1.0);

            let moved_early = compute_path_transform(choreo, vp, 0.12, 0.0, 0.0, false);
            let moved_loop = compute_path_transform(choreo, vp, 1.3, 0.0, 0.0, false);
            let has_displacement = (moved_early.dx.abs()
                + moved_early.dy.abs()
                + (moved_early.scale_x - 1.0).abs()
                + moved_early.skew_x.abs()
                + moved_early.rot.abs()
                + (1.0 - moved_early.trim).abs())
                > 0.05;
            assert!(
                has_displacement,
                "wordmark {} ({:?}) should animate real path geometry at t=0.12s",
                wm.key(),
                choreo
            );
            assert!(moved_loop.dx.is_finite() && moved_loop.dy.is_finite());
        }
    }

    #[test]
    fn dark_ink_comic_svg_preserves_crisp_outline_contrast_in_light_mode() {
        let parsed = get_or_parse_wordmark(StageWordmark::InTheLab).expect("parse in_the_lab");
        assert!(
            parsed.has_dark_ink,
            "in_the_lab should detect black manga outlines"
        );
        let dark_outline = resolve_ink(
            RgbaColor {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            },
            PathRole::DarkCutout,
            false,
            true,
        );
        let light_fill = resolve_ink(
            RgbaColor {
                r: 0.96,
                g: 0.95,
                b: 0.92,
                a: 1.0,
            },
            PathRole::PrimaryInk,
            false,
            true,
        );
        assert!(dark_outline.luma() < 0.15);
        assert!(light_fill.luma() > 0.90);
    }
}
