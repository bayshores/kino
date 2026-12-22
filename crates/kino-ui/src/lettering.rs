//! Drawn lettering: the state words of the side panel ("Cutting it up", "Your call") and the
//! hand-cut EXPORT and START letters.
//!
//! Every word is drawn art in one or two inks. It is parsed once, then kept two ways: letter
//! paths for the 1.2 s entrance, and one alpha mask per ink for everything after it. A settled
//! word is a few tinted sprites from GPUI's atlas, so a redraw costs no tessellation, and it asks
//! for no frames.

use std::sync::{LazyLock, OnceLock};
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, ContentMask, Div, Element, ElementId, FillOptions, FillRule, GlobalElementId,
    Hitbox, HitboxBehavior, Hsla, InspectorElementId, LayoutId, MouseMoveEvent, PathBuilder,
    PathStyle, Pixels, Point, SharedString, Stateful, Style, TransformationMatrix, Window, canvas,
    div, point, prelude::*, px, size,
};

use crate::motion::{AnimatedFloat, CubicBezier, EASE_IN, EASE_OUT, mix, motion_reduced};
use crate::theme::hex;

/// How long the letters take to draw themselves in.
const ENTER_SECS: f32 = 1.2;
/// One letter part's own rise and fade; the rest of `ENTER_SECS` is the stagger.
const PART_SECS: f32 = 0.42;
const PART_RISE_PX: f32 = 6.0;
/// How long the old word takes to leave, and how far it slides.
const LEAVE_SECS: f32 = 0.36;
const LEAVE_PX: f32 = 28.0;
/// The new word starts this long after the old one begins to leave.
const ARRIVE_DELAY_SECS: f32 = 0.14;
const REDUCED_SECS: f32 = 0.1;
/// Strength of the part of a word that is not done yet.
const REST_ALPHA: f32 = 0.22;
/// Soft left-to-right fades are painted in this many columns.
const COLUMNS: usize = 24;
/// Masks are rasterized at multiples of this width (the side panel's 296 is one) and scaled to
/// the width asked for, so resizing a panel cannot fill the atlas with sizes.
const MASK_STEP: f32 = 74.0;

/// A drawn word. Its art is parsed on first use and kept (one entry per word).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Word {
    CuttingItUp,
    DialedIn,
    InTheLab,
    MakingItHit,
    MixingItUp,
    LockedIn,
    WaitForIt,
    WatchThis,
    HoldOn,
    GettingToWork,
    InTheKitchen,
    YourCall,
}

impl Word {
    pub const ALL: [Word; 12] = [
        Word::CuttingItUp,
        Word::DialedIn,
        Word::InTheLab,
        Word::MakingItHit,
        Word::MixingItUp,
        Word::LockedIn,
        Word::WaitForIt,
        Word::WatchThis,
        Word::HoldOn,
        Word::GettingToWork,
        Word::InTheKitchen,
        Word::YourCall,
    ];

    /// The word as plain text, for screen readers.
    pub fn label(self) -> &'static str {
        match self {
            Word::CuttingItUp => "Cutting it up",
            Word::DialedIn => "Dialed in",
            Word::InTheLab => "In the lab",
            Word::MakingItHit => "Making it hit",
            Word::MixingItUp => "Mixing it up",
            Word::LockedIn => "Locked in",
            Word::WaitForIt => "Wait for it",
            Word::WatchThis => "Watch this",
            Word::HoldOn => "Hold on",
            Word::GettingToWork => "Getting to work",
            Word::InTheKitchen => "In the kitchen",
            Word::YourCall => "Your call",
        }
    }

    /// The drawing and the box its letters fill in it: `[x, y, width, height]`.
    fn source(self) -> (&'static str, [f32; 4]) {
        macro_rules! stage {
            ($name:literal) => {
                include_str!(concat!("../assets/stage-wordmarks/", $name, ".svg"))
            };
        }
        match self {
            Word::CuttingItUp => (stage!("cutting_it_up"), [75.0, 8.0, 430.0, 235.0]),
            Word::DialedIn => (stage!("dialed_in"), [6.0, 58.0, 567.0, 136.0]),
            Word::InTheLab => (stage!("in_the_lab"), [113.0, 18.0, 357.0, 208.0]),
            Word::MakingItHit => (stage!("making_it_hit"), [52.0, 15.0, 481.0, 220.0]),
            Word::MixingItUp => (stage!("mixing_it_up"), [44.0, 14.0, 492.0, 220.0]),
            Word::LockedIn => (stage!("locked_in"), [103.0, 1.0, 371.0, 244.0]),
            Word::WaitForIt => (stage!("wait_for_it"), [106.0, 34.0, 368.0, 185.0]),
            Word::WatchThis => (stage!("watch_this"), [115.0, 6.0, 361.0, 235.0]),
            Word::HoldOn => (stage!("hold_on"), [3.0, 29.0, 575.0, 187.0]),
            Word::GettingToWork => (stage!("getting_to_work"), [107.0, 11.0, 368.0, 226.0]),
            Word::InTheKitchen => (stage!("in_the_kitchen"), [112.0, 9.0, 355.0, 231.0]),
            Word::YourCall => (
                include_str!("../assets/lettering/your_call.svg"),
                [0.0, 0.0, 296.0, 203.19],
            ),
        }
    }
}

/// The colors a word is drawn in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ink {
    /// The main letters.
    pub light: Hsla,
    /// The second color: banners, shards, an accented letter.
    pub accent: Hsla,
    /// The dark parts. `None` draws nothing there, so what is behind the word shows through.
    pub dark: Option<Hsla>,
}

impl Ink {
    fn of(light: u32, accent: u32) -> Self {
        Self {
            light: hex(light),
            accent: hex(accent),
            dark: None,
        }
    }

    /// Cutting, and other editing work.
    pub fn cut() -> Self {
        Self::of(0xfff6ec, 0xe8732c)
    }

    /// Mixing sound.
    pub fn mix() -> Self {
        Self::of(0xf2fdff, 0x38b9d6)
    }

    /// Waiting for the person.
    pub fn wait() -> Self {
        Self::of(0xf5f8ff, 0x5688ee)
    }

    /// Finished.
    pub fn done() -> Self {
        Self::of(0xf7fff2, 0x58c766)
    }

    /// Stopped by a problem.
    pub fn stop() -> Self {
        Self::of(0xfff4f3, 0xee5a5f)
    }

    /// The same accent with near-black letters, for the light theme.
    pub fn on_light(self) -> Self {
        Self {
            light: hex(0x101c1a),
            ..self
        }
    }
}

/// Height of `word` drawn `width` wide. Words differ: reserve `tallest_word_height` where the
/// word can change and nothing below it may move.
pub fn word_height(word: Word, width: f32) -> f32 {
    let (_, [_, _, w, h]) = word.source();
    width * h / w
}

/// Height of the tallest word drawn `width` wide.
pub fn tallest_word_height(width: f32) -> f32 {
    Word::ALL
        .iter()
        .map(|word| word_height(*word, width))
        .fold(0.0, f32::max)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tone {
    Light,
    Accent,
    Dark,
}

impl Tone {
    /// Which ink a color of the drawing stands for.
    fn of(red: u8, green: u8, blue: u8) -> Self {
        if red > 200 && green > 200 && blue > 170 {
            Tone::Light
        } else if red < 40 && green < 40 && blue < 40 {
            Tone::Dark
        } else {
            Tone::Accent
        }
    }
}

#[derive(Clone, Copy)]
enum Seg {
    Move([f32; 2]),
    Line([f32; 2]),
    Quad([f32; 2], [f32; 2]),
    Cubic([f32; 2], [f32; 2], [f32; 2]),
    Close,
}

/// One drawn shape of a word, in units of the word's box (its width is 1).
struct Part {
    segs: Vec<Seg>,
    tone: Tone,
    opacity: f32,
    rule: FillRule,
    /// Middle of the shape, 0 at the left edge of the word and 1 at the right.
    x: f32,
}

/// Where one ink shows, as an SVG whose alpha is the shape.
struct Mask {
    tone: Tone,
    key: SharedString,
    svg: String,
}

struct Art {
    parts: Vec<Part>,
    masks: Vec<Mask>,
}

/// The parsed art of a word, or `None` if its file cannot be read (a test covers every word).
fn art(word: Word) -> Option<&'static Art> {
    static ART: [OnceLock<Option<Art>>; Word::ALL.len()] = [const { OnceLock::new() }; 12];
    ART[word as usize].get_or_init(|| parse_art(word)).as_ref()
}

fn parse_art(word: Word) -> Option<Art> {
    let (svg, [left, top, width, height]) = word.source();
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).ok()?;
    let mut parts = Vec::new();
    collect_parts(tree.root().children(), [left, top, width], &mut parts);
    if parts.is_empty() {
        return None;
    }
    let masks = [Tone::Light, Tone::Accent, Tone::Dark]
        .into_iter()
        .filter(|tone| parts.iter().any(|part| part.tone == *tone))
        .map(|tone| Mask {
            tone,
            key: format!("lettering/{word:?}/{tone:?}").into(),
            svg: mask_svg(&parts, tone, height / width),
        })
        .collect();
    Some(Art { parts, masks })
}

fn collect_parts(nodes: &[usvg::Node], frame: [f32; 3], out: &mut Vec<Part>) {
    use usvg::tiny_skia_path::PathSegment;
    for node in nodes {
        let path = match node {
            usvg::Node::Group(group) => {
                collect_parts(group.children(), frame, out);
                continue;
            }
            usvg::Node::Path(path) => path,
            _ => continue,
        };
        let Some(fill) = path.fill() else { continue };
        let usvg::Paint::Color(color) = fill.paint() else {
            continue;
        };
        let to_world = path.abs_transform();
        let mut span = (f32::INFINITY, f32::NEG_INFINITY);
        let mut at = |p: usvg::tiny_skia_path::Point| {
            let x = to_world.sx * p.x + to_world.kx * p.y + to_world.tx;
            let y = to_world.ky * p.x + to_world.sy * p.y + to_world.ty;
            let spot = [(x - frame[0]) / frame[2], (y - frame[1]) / frame[2]];
            span = (span.0.min(spot[0]), span.1.max(spot[0]));
            spot
        };
        let segs = path
            .data()
            .segments()
            .map(|seg| match seg {
                PathSegment::MoveTo(p) => Seg::Move(at(p)),
                PathSegment::LineTo(p) => Seg::Line(at(p)),
                PathSegment::QuadTo(c, p) => Seg::Quad(at(c), at(p)),
                PathSegment::CubicTo(a, b, p) => Seg::Cubic(at(a), at(b), at(p)),
                PathSegment::Close => Seg::Close,
            })
            .collect();
        out.push(Part {
            segs,
            tone: Tone::of(color.red, color.green, color.blue),
            opacity: fill.opacity().get(),
            rule: match fill.rule() {
                usvg::FillRule::EvenOdd => FillRule::EvenOdd,
                usvg::FillRule::NonZero => FillRule::NonZero,
            },
            x: ((span.0 + span.1) / 2.0).clamp(0.0, 1.0),
        });
    }
}

/// An SVG that is opaque where `tone` is the topmost ink: every part is painted in order, white
/// for this ink and black for the others, and the result becomes the alpha.
fn mask_svg(parts: &[Part], tone: Tone, ratio: f32) -> String {
    use std::fmt::Write;
    const UNIT: f32 = 1000.0;
    let height = UNIT * ratio;
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{UNIT}\" height=\"{height}\" \
         viewBox=\"0 0 {UNIT} {height}\"><mask id=\"m\" maskUnits=\"userSpaceOnUse\" x=\"0\" \
         y=\"0\" width=\"{UNIT}\" height=\"{height}\">"
    );
    let spot = |p: [f32; 2]| format!("{:.2} {:.2}", p[0] * UNIT, p[1] * UNIT);
    for part in parts {
        let color = if part.tone == tone { "#fff" } else { "#000" };
        let rule = match part.rule {
            FillRule::EvenOdd => "evenodd",
            FillRule::NonZero => "nonzero",
        };
        let _ = write!(
            svg,
            "<path fill=\"{color}\" fill-opacity=\"{}\" fill-rule=\"{rule}\" d=\"",
            part.opacity
        );
        for seg in &part.segs {
            svg.push_str(&match *seg {
                Seg::Move(p) => format!("M{}", spot(p)),
                Seg::Line(p) => format!("L{}", spot(p)),
                Seg::Quad(c, p) => format!("Q{} {}", spot(c), spot(p)),
                Seg::Cubic(a, b, p) => format!("C{} {} {}", spot(a), spot(b), spot(p)),
                Seg::Close => "Z".to_string(),
            });
        }
        svg.push_str("\"/>");
    }
    let _ = write!(
        svg,
        "</mask><rect width=\"{UNIT}\" height=\"{height}\" fill=\"#fff\" mask=\"url(#m)\"/></svg>"
    );
    svg
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// How far a letter part at `x` (0 to 1) has arrived, `t` seconds into the entrance.
fn part_progress(x: f32, t: f32) -> f32 {
    let delay = x * (ENTER_SECS - PART_SECS);
    EASE_OUT.sample(((t - delay) / PART_SECS).clamp(0.0, 1.0))
}

/// How much of the old word is left at `x`, `t` seconds after it was replaced. The left edge
/// goes first.
fn leave_alpha(x: f32, t: f32) -> f32 {
    1.0 - smooth((t - x * LEAVE_SECS * 0.45) / (LEAVE_SECS * 0.55))
}

/// What is drawn, apart from any motion.
#[derive(Clone, Copy)]
struct Look {
    word: Word,
    ink: Ink,
    filled: f32,
}

/// A word that is going away.
#[derive(Clone, Copy)]
struct Leaving {
    look: Look,
    /// How far into its own entrance it was, in seconds.
    entered: f32,
    /// Seconds since it was replaced.
    age: f32,
}

/// Everything one frame of a word depends on.
#[derive(Clone, Copy)]
struct Pose {
    look: Look,
    /// Seconds into the entrance, at least `ENTER_SECS` when it is over.
    entered: f32,
    leaving: Option<Leaving>,
    /// Reduce Motion: only opacity changes, over `REDUCED_SECS`.
    still: bool,
}

/// The part of `bounds` between two shares of its width, tall enough for the letters' rise. Its
/// sides sit on whole screen pixels, so neighbors neither overlap nor leave a line between them.
fn columns_between(
    bounds: Bounds<Pixels>,
    from: f32,
    to: f32,
    window: &Window,
) -> ContentMask<Pixels> {
    let slack = px(LEAVE_PX);
    let scale = window.scale_factor();
    let snap = |x: Pixels| px((f32::from(x) * scale).round() / scale);
    let left = if from <= 0.0 {
        snap(bounds.left() - slack)
    } else {
        snap(bounds.left() + bounds.size.width * from)
    };
    let right = if to >= 1.0 {
        snap(bounds.right() + slack)
    } else {
        snap(bounds.left() + bounds.size.width * to)
    };
    ContentMask {
        bounds: Bounds::from_corners(
            point(left, bounds.top() - slack),
            point(right.max(left), bounds.bottom() + slack),
        ),
    }
}

/// Paints one cached mask over `bounds` in `color`.
fn paint_mask(
    key: &SharedString,
    svg: &str,
    bounds: Bounds<Pixels>,
    color: Hsla,
    window: &mut Window,
    cx: &App,
) {
    if color.a <= 0.0 || bounds.size.width <= px(0.0) {
        return;
    }
    let width = f32::from(bounds.size.width);
    let drawn = (width / MASK_STEP).ceil() * MASK_STEP;
    let shrink = width / drawn;
    let sprite = Bounds::new(bounds.origin, bounds.size.map(|side| side / shrink));
    let scale = window.scale_factor();
    let origin = bounds.origin.scale(scale);
    let place = TransformationMatrix::unit()
        .translate(origin)
        .scale(size(shrink, shrink))
        .translate(point(-origin.x, -origin.y));
    // The art is compiled in and a test reads every mask, so there is no error to show.
    let _ = window.paint_svg(sprite, key.clone(), Some(svg.as_bytes()), place, color, cx);
}

/// Paints the settled word: full ink left of `filled`, a faint one-color ghost right of it.
fn paint_settled(
    look: &Look,
    bounds: Bounds<Pixels>,
    alpha: impl Fn(f32) -> f32,
    uniform: bool,
    window: &mut Window,
    cx: &App,
) {
    let Look { word, ink, filled } = *look;
    let Some(art) = art(word) else { return };
    let columns = if uniform { 1 } else { COLUMNS };
    for column in 0..columns {
        let from = column as f32 / columns as f32;
        let to = (column + 1) as f32 / columns as f32;
        let strength = alpha((from + to) / 2.0);
        if strength <= 0.0 {
            continue;
        }
        for (from, to, done) in [(from, to.min(filled), true), (from.max(filled), to, false)] {
            if from >= to {
                continue;
            }
            let clip = columns_between(bounds, from, to, window);
            window.with_content_mask(Some(clip), |window| {
                for mask in &art.masks {
                    let color = match (mask.tone, done) {
                        (Tone::Dark, _) if ink.dark.is_none() => continue,
                        (Tone::Dark, false) => continue,
                        (Tone::Dark, true) => ink.dark.unwrap_or(ink.light),
                        (Tone::Light, _) | (Tone::Accent, false) => ink.light,
                        (Tone::Accent, true) => ink.accent,
                    };
                    let share = if done { 1.0 } else { REST_ALPHA };
                    let color = color.opacity(strength * share);
                    paint_mask(&mask.key, &mask.svg, bounds, color, window, cx);
                }
            });
        }
    }
}

/// Paints the letters of the done share while they draw themselves in.
fn paint_arriving(pose: &Pose, bounds: Bounds<Pixels>, window: &mut Window) {
    let Some(art) = art(pose.look.word) else {
        return;
    };
    let mask = columns_between(bounds, 0.0, pose.look.filled, window);
    window.with_content_mask(Some(mask), |window| {
        for part in &art.parts {
            let color = match part.tone {
                Tone::Light => pose.look.ink.light,
                Tone::Accent => pose.look.ink.accent,
                Tone::Dark => match pose.look.ink.dark {
                    Some(dark) => dark,
                    None => continue,
                },
            };
            let progress = part_progress(part.x, pose.entered);
            if progress <= 0.0 {
                continue;
            }
            let scale = f32::from(bounds.size.width);
            let rise = px(PART_RISE_PX * (1.0 - progress));
            let at = |p: [f32; 2]| bounds.origin + point(px(p[0] * scale), px(p[1] * scale) + rise);
            let color = color.opacity(progress * part.opacity);
            paint_segs(&part.segs, part.rule, at, color, window);
        }
    });
}

fn paint_segs(
    segs: &[Seg],
    fill_rule: FillRule,
    at: impl Fn([f32; 2]) -> Point<Pixels>,
    color: Hsla,
    window: &mut Window,
) {
    let mut path = PathBuilder::fill().with_style(PathStyle::Fill(FillOptions { fill_rule }));
    for seg in segs {
        match *seg {
            Seg::Move(p) => path.move_to(at(p)),
            Seg::Line(p) => path.line_to(at(p)),
            Seg::Quad(c, p) => path.curve_to(at(p), at(c)),
            Seg::Cubic(a, b, p) => path.cubic_bezier_to(at(p), at(a), at(b)),
            Seg::Close => path.close(),
        }
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn paint_pose(pose: &Pose, bounds: Bounds<Pixels>, window: &mut Window, cx: &App) {
    let box_of = |word: Word| {
        let width = f32::from(bounds.size.width);
        Bounds::new(
            bounds.origin,
            size(bounds.size.width, px(word_height(word, width))),
        )
    };
    if let Some(old) = &pose.leaving {
        let slide = if pose.still {
            0.0
        } else {
            EASE_IN.sample((old.age / LEAVE_SECS).clamp(0.0, 1.0)) * LEAVE_PX
        };
        let mut place = box_of(old.look.word);
        place.origin.x -= px(slide);
        let still = pose.still;
        let alpha = |x: f32| {
            if still {
                1.0 - old.age / REDUCED_SECS
            } else {
                leave_alpha(x, old.age) * part_progress(x, old.entered)
            }
        };
        paint_settled(&old.look, place, alpha, still, window, cx);
    }
    let look = &pose.look;
    let place = box_of(look.word);
    if pose.still {
        let alpha = (pose.entered / REDUCED_SECS).clamp(0.0, 1.0);
        paint_settled(look, place, |_| alpha, true, window, cx);
    } else if pose.entered >= ENTER_SECS {
        paint_settled(look, place, |_| 1.0, true, window, cx);
    } else {
        // The ghost is one flat tone, so it wipes in softly behind the letters.
        let filled = look.filled;
        let ghost = |x: f32| {
            if x < filled - 1.0 / COLUMNS as f32 {
                0.0
            } else {
                part_progress(x, pose.entered)
            }
        };
        let clip = columns_between(place, filled, 1.0, window);
        if filled < 1.0 {
            window.with_content_mask(Some(clip), |window| {
                paint_settled(look, place, ghost, false, window, cx);
            });
        }
        paint_arriving(pose, place, window);
    }
}

/// When the entrance of the word on screen began.
#[derive(Clone, Copy)]
enum Clock {
    /// Drawn once at its first pose; the clock starts on the next frame, so a slow first frame
    /// cannot swallow the entrance.
    Pending,
    Since(Instant),
    Over,
}

impl Clock {
    fn age(self, now: Instant, over: f32) -> f32 {
        match self {
            Clock::Pending => 0.0,
            Clock::Since(start) => now.saturating_duration_since(start).as_secs_f32(),
            Clock::Over => over,
        }
    }
}

struct WordState {
    word: Word,
    ink: Ink,
    clock: Clock,
    /// The word before this one, and its entrance age when it was replaced.
    old: Option<(Look, f32)>,
    filled: AnimatedFloat,
}

/// The letters themselves; they fill the box `render_word` gives them.
struct Letters {
    word: Word,
    ink: Ink,
    filled: f32,
}

/// Draws `word`, `width` wide, in a box of `word_height`. The left `filled` share (0 to 1) is in
/// full ink, the rest a faint ghost; a new share eases there. The letters draw themselves in when
/// `id` first appears. When `word` changes under the same `id`, the old letters leave to the left
/// while the new ones arrive. Screen readers get the word as text.
pub fn render_word(
    id: impl Into<ElementId>,
    word: Word,
    width: f32,
    ink: Ink,
    filled: f32,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(gpui::Role::Image)
        .aria_label(word.label())
        .relative()
        .flex_shrink_0()
        .w(px(width))
        .h(px(word_height(word, width)))
        .child(Letters {
            word,
            ink,
            filled: filled.clamp(0.0, 1.0),
        })
}

fn fill_parent() -> Style {
    Style {
        position: gpui::Position::Absolute,
        inset: gpui::Edges::all(px(0.0).into()),
        ..Default::default()
    }
}

impl Element for Letters {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some("letters".into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (window.request_layout(fill_parent(), [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(id) = id else { return };
        let (word, ink, filled) = (self.word, self.ink, self.filled);
        let still = motion_reduced(cx);
        let now = crate::motion::now();
        let enter = if still { REDUCED_SECS } else { ENTER_SECS };
        let leave = if still { REDUCED_SECS } else { LEAVE_SECS };
        let (pose, running) = window.with_element_state(id, |state: Option<WordState>, _| {
            let mut state = state.unwrap_or_else(|| WordState {
                word,
                ink,
                // Reduce Motion has nothing to fade from yet, so the first word is just there.
                clock: if still { Clock::Over } else { Clock::Pending },
                old: None,
                filled: AnimatedFloat::settled(filled, FILL_EASE),
            });
            if state.word != word {
                let entered = state.clock.age(now, enter);
                let share = state.filled.value_at(now, still).0;
                let look = Look {
                    word: state.word,
                    ink: state.ink,
                    filled: share,
                };
                state.old = Some((look, entered));
                state.word = word;
                state.clock = Clock::Since(now);
                state.filled.snap(filled);
            } else if let Clock::Pending = state.clock
                && state.filled.elapsed(now).is_none()
                && state.old.is_none()
            {
                state.filled.snap(filled);
            }
            state.ink = ink;
            state.filled.animate_to(filled, now, still);
            let (share, filling) = state.filled.value_at(now, still);
            if !filling {
                state.filled.snap(filled);
            }

            let age = state.clock.age(now, enter);
            let leaving = state.old.filter(|_| age < leave);
            // The new letters wait for the old ones to start leaving.
            let delay = if state.old.is_some() && !still {
                ARRIVE_DELAY_SECS
            } else {
                0.0
            };
            let entered = match state.clock {
                Clock::Over => enter,
                _ => (age - delay).max(0.0),
            };
            let pose = Pose {
                look: Look {
                    word,
                    ink,
                    filled: if filling { share } else { filled },
                },
                entered,
                leaving: leaving.map(|(look, entered)| Leaving { look, entered, age }),
                still,
            };
            match state.clock {
                Clock::Pending => state.clock = Clock::Since(now),
                Clock::Since(_) if entered >= enter => {
                    state.clock = Clock::Over;
                    state.old = None;
                }
                _ => {}
            }
            let running = filling || !matches!(state.clock, Clock::Over);
            ((pose, running), state)
        });
        if running {
            window.request_animation_frame();
        }
        paint_pose(&pose, bounds, window, cx);
    }
}

/// How long a new `filled` share takes to ease in.
const FILL_EASE: Duration = Duration::from_millis(320);

/// One hand-cut capital: its advance width and closed outlines, 100 units tall.
struct Glyph {
    width: f32,
    outlines: &'static [&'static [[f32; 2]]],
}

const E: Glyph = Glyph {
    width: 64.0,
    outlines: &[&[
        [0.0, 0.0],
        [62.0, -4.0],
        [60.0, 22.0],
        [28.0, 24.0],
        [28.0, 38.0],
        [54.0, 37.0],
        [53.0, 60.0],
        [28.0, 61.0],
        [28.0, 76.0],
        [64.0, 73.0],
        [62.0, 100.0],
        [0.0, 98.0],
    ]],
};
const X: Glyph = Glyph {
    width: 92.0,
    outlines: &[&[
        [0.0, 2.0],
        [32.0, 0.0],
        [46.0, 30.0],
        [58.0, -3.0],
        [90.0, 0.0],
        [66.0, 50.0],
        [94.0, 98.0],
        [60.0, 100.0],
        [45.0, 68.0],
        [30.0, 101.0],
        [-3.0, 98.0],
        [24.0, 50.0],
    ]],
};
const P: Glyph = Glyph {
    width: 78.0,
    outlines: &[
        &[
            [0.0, 0.0],
            [50.0, -3.0],
            [76.0, 14.0],
            [78.0, 46.0],
            [56.0, 64.0],
            [30.0, 66.0],
            [31.0, 100.0],
            [0.0, 101.0],
        ],
        &[[29.0, 23.0], [29.0, 43.0], [46.0, 42.0], [48.0, 24.0]],
    ],
};
const O: Glyph = Glyph {
    width: 82.0,
    outlines: &[
        &[
            [14.0, 4.0],
            [62.0, -2.0],
            [82.0, 22.0],
            [80.0, 76.0],
            [60.0, 101.0],
            [16.0, 99.0],
            [-2.0, 76.0],
            [0.0, 24.0],
        ],
        &[[30.0, 28.0], [29.0, 72.0], [50.0, 73.0], [53.0, 27.0]],
    ],
};
const R: Glyph = Glyph {
    width: 84.0,
    outlines: &[
        &[
            [0.0, 0.0],
            [52.0, -3.0],
            [76.0, 16.0],
            [74.0, 44.0],
            [60.0, 56.0],
            [84.0, 99.0],
            [50.0, 101.0],
            [32.0, 66.0],
            [30.0, 100.0],
            [0.0, 98.0],
        ],
        &[[29.0, 23.0], [29.0, 42.0], [45.0, 41.0], [47.0, 24.0]],
    ],
};
const T: Glyph = Glyph {
    width: 80.0,
    outlines: &[&[
        [0.0, 2.0],
        [80.0, -4.0],
        [78.0, 24.0],
        [54.0, 26.0],
        [52.0, 101.0],
        [22.0, 99.0],
        [24.0, 27.0],
        [0.0, 28.0],
    ]],
};
const S: Glyph = Glyph {
    width: 78.0,
    outlines: &[&[
        [12.0, 2.0],
        [74.0, -4.0],
        [72.0, 20.0],
        [34.0, 23.0],
        [33.0, 36.0],
        [62.0, 38.0],
        [78.0, 52.0],
        [74.0, 84.0],
        [56.0, 100.0],
        [0.0, 101.0],
        [2.0, 76.0],
        [44.0, 76.0],
        [46.0, 62.0],
        [14.0, 60.0],
        [0.0, 46.0],
        [2.0, 14.0],
    ]],
};
const A: Glyph = Glyph {
    width: 88.0,
    outlines: &[
        &[
            [28.0, 0.0],
            [60.0, -3.0],
            [90.0, 99.0],
            [58.0, 101.0],
            [52.0, 80.0],
            [34.0, 81.0],
            [28.0, 100.0],
            [-3.0, 98.0],
        ],
        &[[43.0, 30.0], [38.0, 58.0], [49.0, 57.0]],
    ],
};

/// Height in units that both cut buttons are drawn at.
const CUT_HEIGHT: f32 = 44.0;
/// Size of a letter: 100 glyph units are 17 units of the button.
const CUT_LETTER: f32 = 0.17;

/// One of the two drawn action buttons.
struct Cut {
    label: &'static str,
    width: f32,
    glyphs: &'static [Glyph],
    /// Each letter's own drop and tilt, so the row looks cut by hand.
    drop: &'static [f32],
    tilt: &'static [f32],
    start: f32,
    gap: f32,
    /// Extra room after the first letter.
    first_gap: f32,
    /// The letter in the accent color at rest.
    marked: usize,
    /// Strength of the glow at rest; it is 1 on hover.
    rest_glow: f32,
    /// Alpha of the shape's flat base and of the glow, each drawn once and tinted.
    base: LazyLock<(SharedString, String)>,
    glow: LazyLock<(SharedString, String)>,
}

fn cut_masks(name: &str, width: f32, glow: bool) -> (SharedString, String) {
    let right = width - 12.0;
    let shape = format!(
        "M22.2 0L{right} 0Q{width} 0 {width} 12L{width} 32Q{width} 44 {right} 44L4.2 44\
         Q0.8 44 1.9 40.8L14.6 5.4Q16.6 0 22.2 0Z"
    );
    let (defs, fill) = if glow {
        // Lit from below the right end, wider than tall.
        (
            format!(
                "<radialGradient id=\"g\" gradientUnits=\"userSpaceOnUse\" cx=\"0\" cy=\"0\" \
                 r=\"1\" gradientTransform=\"translate({} {}) scale({} {})\">\
                 <stop offset=\"0\" stop-color=\"#fff\" stop-opacity=\"0.95\"/>\
                 <stop offset=\"0.4\" stop-color=\"#fff\" stop-opacity=\"0.55\"/>\
                 <stop offset=\"1\" stop-color=\"#fff\" stop-opacity=\"0.12\"/></radialGradient>",
                width * 0.78,
                CUT_HEIGHT * 1.05,
                width * 1.05,
                CUT_HEIGHT * 1.3
            ),
            "url(#g)",
        )
    } else {
        (String::new(), "#fff")
    };
    let kind = if glow { "glow" } else { "base" };
    (
        format!("lettering/{name}/{kind}").into(),
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"44\" \
             viewBox=\"0 0 {width} 44\">{defs}<path d=\"{shape}\" fill=\"{fill}\"/></svg>"
        ),
    )
}

static EXPORT: Cut = Cut {
    label: "Export",
    width: 124.0,
    glyphs: &[E, X, P, O, R, T],
    drop: &[0.0, -0.7, 0.4, -0.3, 0.6, -0.5],
    tilt: &[2.0, -3.0, 1.0, -2.0, 2.0, -2.0],
    start: 20.5,
    gap: 1.5,
    first_gap: 3.0,
    marked: 1,
    rest_glow: 0.4,
    base: LazyLock::new(|| cut_masks("export", 124.0, false)),
    glow: LazyLock::new(|| cut_masks("export", 124.0, true)),
};

static START: Cut = Cut {
    label: "Start",
    width: 112.0,
    glyphs: &[S, T, A, R, T],
    drop: &[0.3, -0.6, 0.3, -0.4, 0.5],
    tilt: &[-2.0, 2.0, -1.0, 3.0, -3.0],
    start: 20.0,
    gap: 1.6,
    first_gap: 1.6,
    marked: 2,
    rest_glow: 0.82,
    base: LazyLock::new(|| cut_masks("start", 112.0, false)),
    glow: LazyLock::new(|| cut_masks("start", 112.0, true)),
};

/// The colors of a drawn button.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CutInk {
    pub letters: Hsla,
    /// The marked letter, and each letter while it hops.
    pub accent: Hsla,
    /// The light inside the shape, stronger on hover.
    pub glow: Hsla,
    /// The flat tone under the glow.
    pub base: Hsla,
}

impl CutInk {
    /// Letters, accent and glow over the dark tone the side panel uses.
    pub fn on_dark(letters: Hsla, accent: Hsla, glow: Hsla) -> Self {
        Self {
            letters,
            accent,
            glow,
            base: hex(0x000000).opacity(0.4),
        }
    }

    /// Near-black letters over a pale tone, for the light theme.
    pub fn on_light(accent: Hsla, glow: Hsla) -> Self {
        Self {
            letters: hex(0x101c1a),
            accent,
            glow,
            base: hex(0xffffff).opacity(0.6),
        }
    }
}

/// Seconds the letters take to hop past, and to settle back.
const CUT_IN: Duration = Duration::from_millis(350);
const CUT_OUT: Duration = Duration::from_millis(220);
const LINEAR: CubicBezier = CubicBezier::new(0.0, 0.0, 1.0, 1.0);
/// Highest hop of a letter, in button units.
const CUT_HOP: f32 = 8.5;

/// Hop height (units) and accent share (0 to 1) of letter `index` at `hover` 0 to 1: a wave runs
/// from the first letter to the last, and leaves the accent on the last one.
fn cut_letter(cut: &Cut, index: usize, hover: f32) -> (f32, f32) {
    let last = (cut.glyphs.len() - 1) as f32;
    let i = index as f32;
    let peak = -1.07 + hover * (last + 1.54);
    let near = ((i - peak).abs() / 1.6).min(1.0);
    let swell = (near * std::f32::consts::FRAC_PI_2).cos().powi(2);
    let hop = CUT_HOP * swell * smooth(hover / 0.12) * smooth((1.0 - hover) / 0.2);
    let mut accent = smooth((hop - 1.6) / 2.4);
    if index == cut.marked {
        accent = accent.max(1.0 - smooth(hover / 0.5));
    }
    if index == cut.glyphs.len() - 1 {
        accent = accent.max(smooth((hover - 0.75) / 0.25));
    }
    (hop, accent)
}

fn paint_cut(
    cut: &Cut,
    bounds: Bounds<Pixels>,
    ink: &CutInk,
    hover: f32,
    window: &mut Window,
    cx: &App,
) {
    let (key, svg) = &*cut.base;
    paint_mask(key, svg, bounds, ink.base, window, cx);
    let lit = cut.rest_glow + (1.0 - cut.rest_glow) * smooth(hover);
    let (key, svg) = &*cut.glow;
    paint_mask(key, svg, bounds, ink.glow.opacity(lit), window, cx);

    let unit = f32::from(bounds.size.height) / CUT_HEIGHT;
    let mut left = cut.start;
    for (index, glyph) in cut.glyphs.iter().enumerate() {
        let (hop, accent) = cut_letter(cut, index, hover);
        let top = 13.2 + cut.drop[index] - hop;
        // The tilt is counterclockwise, around the top left corner of the letter's own box.
        let (sin, cos) = (-(cut.tilt[index] + hop * 1.6)).to_radians().sin_cos();
        let at = |p: [f32; 2]| {
            let x = (p[0] + 4.0) * CUT_LETTER;
            let y = (p[1] + 5.0) * CUT_LETTER;
            bounds.origin
                + point(
                    px((left + x * cos - y * sin) * unit),
                    px((top + x * sin + y * cos) * unit),
                )
        };
        let mut path = PathBuilder::fill();
        for outline in glyph.outlines {
            path.move_to(at(outline[0]));
            for spot in &outline[1..] {
                path.line_to(at(*spot));
            }
            path.close();
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, mix(ink.letters, ink.accent, accent));
        }
        let gap = if index == 0 { cut.first_gap } else { cut.gap };
        left += glyph.width * CUT_LETTER + gap;
    }
}

/// The letters and shape of a drawn button; they fill the box they are given.
struct CutLetters {
    cut: &'static Cut,
    ink: CutInk,
    hover: Option<f32>,
}

fn render_cut(
    cut: &'static Cut,
    id: impl Into<ElementId>,
    height: f32,
    ink: CutInk,
    hover: Option<f32>,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(cut.label)
        .relative()
        .flex_shrink_0()
        .w(px(height * cut.width / CUT_HEIGHT))
        .h(px(height))
        .child(CutLetters { cut, ink, hover })
}

/// The drawn EXPORT button, `height` tall and 124/44 as wide: a slanted shape with a glow, and
/// cut letters with an accent X. `hover` 0 to 1 plays the hop; `None` follows the pointer. The
/// box never changes size. Screen readers get a button named "Export"; add the click handler.
pub fn render_export_cut(
    id: impl Into<ElementId>,
    height: f32,
    ink: CutInk,
    hover: Option<f32>,
) -> Stateful<Div> {
    render_cut(&EXPORT, id, height, ink, hover)
}

/// The drawn START button, `height` tall and 112/44 as wide; like `render_export_cut`, with an
/// accent A.
pub fn render_start_cut(
    id: impl Into<ElementId>,
    height: f32,
    ink: CutInk,
    hover: Option<f32>,
) -> Stateful<Div> {
    render_cut(&START, id, height, ink, hover)
}

/// The slanted shape that sits left of EXPORT (the project title's). It fills its parent: put it
/// first in a `relative()` box and the text over it. Next to a 124 wide EXPORT it overlaps by 14,
/// so both slants run side by side.
pub fn title_cut_shape(color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let unit = f32::from(bounds.size.height) / CUT_HEIGHT;
            let width = f32::from(bounds.size.width) / unit;
            let segs = [
                Seg::Move([12.0, 0.0]),
                Seg::Line([width - 4.2, 0.0]),
                Seg::Quad([width - 0.8, 0.0], [width - 1.9, 3.2]),
                Seg::Line([width - 14.6, 38.6]),
                Seg::Quad([width - 16.6, 44.0], [width - 22.2, 44.0]),
                Seg::Line([12.0, 44.0]),
                Seg::Quad([0.0, 44.0], [0.0, 32.0]),
                Seg::Line([0.0, 12.0]),
                Seg::Quad([0.0, 0.0], [12.0, 0.0]),
                Seg::Close,
            ];
            let at = |p: [f32; 2]| bounds.origin + point(px(p[0] * unit), px(p[1] * unit));
            paint_segs(&segs, FillRule::NonZero, at, color, window);
        },
    )
    .absolute()
    .inset_0()
}

impl Element for CutLetters {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some("cut".into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (window.request_layout(fill_parent(), [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        _cx: &mut App,
    ) -> Hitbox {
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let hover = match (self.hover, id) {
            (Some(hover), _) => hover.clamp(0.0, 1.0),
            (None, None) => 0.0,
            (None, Some(id)) => {
                let over = hitbox.is_hovered(window);
                let still = motion_reduced(cx);
                let hover =
                    window.with_element_state(id, |state: Option<AnimatedFloat>, window| {
                        let mut hover =
                            state.unwrap_or_else(|| AnimatedFloat::settled(0.0, CUT_IN));
                        let (target, time) = if over { (1.0, CUT_IN) } else { (0.0, CUT_OUT) };
                        hover.animate_to_with_curve(
                            target,
                            time,
                            LINEAR,
                            crate::motion::now(),
                            still,
                        );
                        (hover.sample(window, still), hover)
                    });
                let view = window.current_view();
                let hitbox = hitbox.clone();
                window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
                    if phase.capture() && hitbox.is_hovered(window) != over {
                        cx.notify(view);
                    }
                });
                hover
            }
        };
        paint_cut(self.cut, bounds, &self.ink, hover, window, cx);
    }
}

/// Renders offscreen frames of the words and the drawn buttons, to compare with the design.
/// Used by `tests/headless_render.rs` when `KINO_LETTERING_QA_DIR` is set.
#[doc(hidden)]
pub fn capture_lettering_qa_pngs(out_dir: &std::path::Path) {
    type Draw = Box<dyn Fn(&mut Window, &App)>;
    struct QaView {
        field: Hsla,
        draw: std::rc::Rc<Draw>,
    }
    impl Render for QaView {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let draw = self.draw.clone();
            div()
                .size_full()
                .bg(self.field)
                .child(canvas(|_, _, _| {}, move |_, _, window, cx| draw(window, cx)).size_full())
        }
    }
    let shot = |file: &str, width: f32, height: f32, field: u32, draw: Draw| {
        let field = hex(field);
        crate::capture_headless_png(width, height, &out_dir.join(file), move |_, _| QaView {
            field,
            draw: std::rc::Rc::new(draw),
        })
        .unwrap_or_else(|err| panic!("capture {file} failed: {err}"));
    };
    let place =
        |x: f32, y: f32, w: f32, h: f32| Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
    let settled = |word, ink, filled| Pose {
        look: Look { word, ink, filled },
        entered: ENTER_SECS,
        leaving: None,
        still: false,
    };

    // Every word, settled, 14 of 26 done; then the same words from their letter paths.
    for (file, entered) in [
        ("words.png", ENTER_SECS),
        ("words-paths.png", ENTER_SECS - 0.0001),
    ] {
        let draw = move |window: &mut Window, cx: &App| {
            for (index, word) in Word::ALL.into_iter().enumerate() {
                let inks = [
                    Ink::cut(),
                    Ink::mix(),
                    Ink::wait(),
                    Ink::done(),
                    Ink::stop(),
                ];
                let (column, row) = ((index % 4) as f32, (index / 4) as f32);
                let at = place(20.0 + column * 320.0, 20.0 + row * 220.0, 296.0, 200.0);
                let filled = if index % 2 == 0 { 14.0 / 26.0 } else { 1.0 };
                let mut pose = settled(word, inks[index % 5], filled);
                pose.entered = entered;
                paint_pose(&pose, at, window, cx);
            }
        };
        shot(file, 1300.0, 690.0, 0x1b2a22, Box::new(draw));
    }
    // The entrance, then a word change.
    let draw = move |window: &mut Window, cx: &App| {
        for (index, t) in [0.1, 0.3, 0.6, 0.9].into_iter().enumerate() {
            let at = place(20.0 + index as f32 * 320.0, 20.0, 296.0, 200.0);
            let mut pose = settled(Word::CuttingItUp, Ink::cut(), 14.0 / 26.0);
            pose.entered = t;
            paint_pose(&pose, at, window, cx);
        }
        for (index, t) in [0.08_f32, 0.16, 0.26, 0.5].into_iter().enumerate() {
            let at = place(20.0 + index as f32 * 320.0, 220.0, 296.0, 200.0);
            let mut pose = settled(Word::YourCall, Ink::wait(), 1.0);
            pose.entered = (t - ARRIVE_DELAY_SECS).max(0.0);
            pose.leaving = (t < LEAVE_SECS).then_some(Leaving {
                look: settled(Word::CuttingItUp, Ink::cut(), 14.0 / 26.0).look,
                entered: ENTER_SECS,
                age: t,
            });
            paint_pose(&pose, at, window, cx);
        }
    };
    shot("motion.png", 1300.0, 440.0, 0x1b2a22, Box::new(draw));
    // The four hover pictures of the design, three times the real size.
    let warm = CutInk::on_dark(hex(0xfff6ec), hex(0xff9a55), hex(0xe8732c));
    for (index, hover) in [0.0, 0.286, 0.714, 1.0].into_iter().enumerate() {
        let draw = move |window: &mut Window, cx: &App| {
            paint_cut(
                &EXPORT,
                place(44.0, 46.0, 372.0, 132.0),
                &warm,
                hover,
                window,
                cx,
            );
        };
        let file = format!("export-hover-{}.png", index + 1);
        shot(&file, 460.0, 260.0, 0x180a08, Box::new(draw));
    }
    let blue = CutInk {
        letters: hex(0xf5f8ff),
        accent: hex(0xa9c5ff),
        glow: hex(0x5688ee),
        base: hex(0xffffff).opacity(0.08),
    };
    let draw = move |window: &mut Window, cx: &App| {
        for (index, hover) in [0.0, 0.286, 0.714, 1.0].into_iter().enumerate() {
            let at = place(20.0 + index as f32 * 130.0, 16.0, 112.0, 44.0);
            paint_cut(&START, at, &blue, hover, window, cx);
        }
    };
    shot("start.png", 550.0, 76.0, 0x101a30, Box::new(draw));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_has_letters_and_a_mask_for_each_ink() {
        for word in Word::ALL {
            let art = art(word).unwrap_or_else(|| panic!("{word:?} did not parse"));
            assert!(art.parts.iter().all(|part| !part.segs.is_empty()));
            assert!(
                art.masks.iter().any(|mask| mask.tone == Tone::Light),
                "{word:?}"
            );
            let ratio = word_height(word, 1.0);
            assert!(ratio > 0.2 && ratio < 0.7, "{word:?}: {ratio}");
            for mask in &art.masks {
                let tree = usvg::Tree::from_str(&mask.svg, &usvg::Options::default()).unwrap();
                let shape = tree.size().height() / tree.size().width();
                assert!(
                    (shape - ratio).abs() < 0.001,
                    "{word:?} mask is {shape}, not {ratio}"
                );
            }
        }
        assert_eq!(
            tallest_word_height(296.0),
            word_height(Word::YourCall, 296.0)
        );
    }

    #[test]
    fn letters_arrive_left_to_right_and_the_entrance_ends_on_time() {
        assert_eq!(part_progress(0.0, 0.0), 0.0);
        assert!(part_progress(0.1, 0.3) > part_progress(0.6, 0.3));
        for x in [0.0, 0.5, 1.0] {
            assert!(part_progress(x, ENTER_SECS) > 0.999);
            assert_eq!(leave_alpha(x, 0.0), 1.0);
            assert!(leave_alpha(x, LEAVE_SECS) < 0.001);
        }
    }

    #[test]
    fn export_hop_starts_and_ends_flat_and_moves_the_accent_to_the_last_letter() {
        for cut in [&EXPORT, &START] {
            let last = cut.glyphs.len() - 1;
            for index in 0..=last {
                let (hop, accent) = cut_letter(cut, index, 0.0);
                assert_eq!(hop, 0.0);
                assert_eq!(accent, f32::from(index == cut.marked));
                let (hop, accent) = cut_letter(cut, index, 1.0);
                assert_eq!(hop, 0.0);
                assert_eq!(accent, f32::from(index == last));
            }
            assert!(cut_letter(cut, 1, 0.286).0 > 6.0);
        }
    }
}
