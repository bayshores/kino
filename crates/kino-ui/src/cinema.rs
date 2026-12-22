//! The shared parts of the cinema look: buttons that light up from inside, choices with a marker
//! that slides, translucent slabs, chat bubbles and the pill behind the window's traffic lights.
//!
//! How a lit box works, in one frame:
//! 1. `lit` keeps a small `Lit` state per control: how strong its light is and where it sits.
//! 2. The light is one soft round picture per color (`light_picture`), built once and kept. It is
//!    painted inside the control and clipped by the control's rounded corners.
//! 3. The pointer only moves the light. No box ever changes its place or size.
//!
//! Boxes are translucent on purpose: the window's one color field shows through them.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    AnyElement, App, Bounds, ClickEvent, Corners, Div, ElementId, FontWeight, Hsla, MouseButton,
    MouseMoveEvent, PathBuilder, Pixels, Point, RenderImage, Role, SharedString, Stateful, Window,
    canvas, div, point, prelude::*, px, size, transparent_black,
};

use crate::motion::{MotionSpec, SoftColor, SoftValue, motion_reduced, slide_probe, sliding_thumb};
use crate::theme::{KinoTheme, hex, hexa};

pub use kino_platform::Tap;

/// The light of a button nobody gave a color.
pub(crate) const REST_GLOW: u32 = 0x5688ee;
/// Where a light waits before the pointer comes: below the lower left corner (fractions).
const LIGHT_HOME: (f32, f32) = (0.12, 1.1);
/// Room kept inside every control for the keyboard focus ring.
const RING: f32 = 2.0;

// ---------------------------------------------------------------------------
// Colors
// ---------------------------------------------------------------------------

/// Words and marks at full strength.
pub fn ink(theme: &KinoTheme) -> Hsla {
    theme.fg0
}

/// The fill of a resting button.
pub fn soft_fill(theme: &KinoTheme) -> Hsla {
    theme.boxes.soft
}

/// The marker of the picked option: the row's own glow, or the solid fill of the macOS settings.
pub(crate) fn marker_fill(glow: Hsla, theme: &KinoTheme) -> Hsla {
    if theme.increase_contrast || theme.reduce_transparency {
        return theme.boxes.marker;
    }
    glow.opacity(if theme.mode.is_dark() { 0.46 } else { 0.38 })
}

/// The outline of a box: drawn only under macOS "Increase contrast".
fn outline(theme: &KinoTheme) -> Hsla {
    if theme.increase_contrast {
        theme.line
    } else {
        transparent_black()
    }
}

/// How strongly a fully lit control shows its color.
fn light_strength(theme: &KinoTheme) -> f32 {
    if theme.mode.is_dark() { 0.85 } else { 0.6 }
}

// ---------------------------------------------------------------------------
// The light
// ---------------------------------------------------------------------------

/// Side of a light picture. Big enough that moving it by one of its pixels is never seen.
const LIGHT_SIDE: u32 = 256;
/// Most colors kept at once (256 KB each); the one unused longest goes first.
const LIGHTS_MAX: usize = 12;

thread_local! {
    /// Light pictures by color, the last used at the end.
    static LIGHTS: RefCell<Vec<(u32, Arc<RenderImage>)>> = const { RefCell::new(Vec::new()) };
}

/// The color a light is kept under: 32 steps per channel, so a color on its way to another one
/// makes a few pictures and not one per frame.
fn light_key(color: Hsla) -> u32 {
    let c = color.to_rgb();
    [c.r, c.g, c.b].iter().fold(0, |key, part| {
        key << 8 | ((part.clamp(0.0, 1.0) * 31.0).round() as u32 * 255 / 31)
    })
}

/// Red, green, blue and opacity of a round light that is solid in the middle and clear at the rim.
fn light_pixels(key: u32) -> Vec<u8> {
    let [_, r, g, b] = key.to_be_bytes();
    let middle = (LIGHT_SIDE as f32 - 1.0) / 2.0;
    let mut pixels = Vec::with_capacity((LIGHT_SIDE * LIGHT_SIDE * 4) as usize);
    for y in 0..LIGHT_SIDE {
        for x in 0..LIGHT_SIDE {
            let away = (x as f32 - middle).hypot(y as f32 - middle) / (middle - 1.0);
            let light = 0.5 + 0.5 * (away.min(1.0) * std::f32::consts::PI).cos();
            // Half a level of fixed grain hides the steps of 8-bit opacity.
            let grain = (x.wrapping_mul(0x9e37) ^ y.wrapping_mul(0x79b9)).wrapping_mul(0x5bd1);
            let grain = ((grain >> 8) & 0xff) as f32 / 255.0;
            let alpha = if away >= 1.0 {
                0.0
            } else {
                light * 254.0 + grain
            };
            pixels.extend_from_slice(&[r, g, b, alpha as u8]);
        }
    }
    pixels
}

/// The light picture for `color`, built the first time and kept.
fn light_picture(color: Hsla, window: &mut Window, cx: &mut App) -> Option<Arc<RenderImage>> {
    let key = light_key(color);
    let (picture, dropped) = LIGHTS.with(|lights| {
        let mut lights = lights.borrow_mut();
        let entry = match lights.iter().position(|(k, _)| *k == key) {
            Some(at) => lights.remove(at),
            None => {
                let pixels = light_pixels(key);
                (
                    key,
                    crate::shell::rgba_to_render_image(LIGHT_SIDE, LIGHT_SIDE, &pixels)?,
                )
            }
        };
        let dropped = (lights.len() >= LIGHTS_MAX).then(|| lights.remove(0).1);
        let picture = entry.1.clone();
        lights.push(entry);
        Some((picture, dropped))
    })?;
    if let Some(old) = dropped {
        cx.drop_image(old, Some(window));
    }
    Some(picture)
}

/// The light of one control between frames.
struct Lit {
    /// 0 = dark, 1 = fully lit.
    strength: SoftValue,
    /// Where the light's middle is, as fractions of the control.
    x: SoftValue,
    y: SoftValue,
    press: SoftValue,
    color: SoftColor,
    hovered: bool,
    pressed: bool,
    pointer: Option<Point<Pixels>>,
    /// Where the control was drawn last.
    bounds: Rc<Cell<Bounds<Pixels>>>,
}

/// What to draw of a `Lit` in one frame.
struct LitFrame {
    strength: f32,
    middle: (f32, f32),
    press: f32,
    color: Hsla,
    moving: bool,
}

impl Lit {
    fn new(rest: f32, color: Hsla) -> Self {
        Self {
            strength: SoftValue::fade(rest, MotionSpec::HOVER),
            x: SoftValue::new(LIGHT_HOME.0, MotionSpec::HOVER),
            y: SoftValue::new(LIGHT_HOME.1, MotionSpec::HOVER),
            press: SoftValue::fade(0.0, MotionSpec::PRESS_OUT),
            color: SoftColor::new(color, MotionSpec::LIGHT),
            hovered: false,
            pressed: false,
            pointer: None,
            bounds: Rc::new(Cell::new(Bounds::default())),
        }
    }

    /// Where the light wants to be: under the pointer, a little low, or back home.
    fn aim(&self) -> (f32, f32) {
        let bounds = self.bounds.get();
        match self.pointer.filter(|_| self.hovered) {
            Some(at) if bounds.size.width > px(0.0) && bounds.size.height > px(0.0) => {
                let x = (at.x - bounds.origin.x) / bounds.size.width;
                let y = (at.y - bounds.origin.y) / bounds.size.height;
                (x.clamp(0.0, 1.0), 0.45 + 0.55 * y.clamp(0.0, 1.0))
            }
            _ => LIGHT_HOME,
        }
    }

    fn step(&mut self, rest: f32, color: Hsla, now: Instant, reduce_motion: bool) -> LitFrame {
        let (strength, pace) = if self.hovered {
            (1.0, MotionSpec::HOVER)
        } else {
            (rest, MotionSpec::LEAVE)
        };
        self.strength.set_over(strength, pace, now);
        // Under Reduce Motion the light stays home and only fades.
        let (x, y) = if reduce_motion {
            LIGHT_HOME
        } else {
            self.aim()
        };
        self.x.set_over(x, pace, now);
        self.y.set_over(y, pace, now);
        let (press, pace) = if self.pressed && self.hovered {
            (1.0, MotionSpec::PRESS_IN)
        } else {
            (0.0, MotionSpec::PRESS_OUT)
        };
        self.press.set_over(press, pace, now);
        self.color.set(color, now);
        if !self.strength.is_moving() && self.strength.target() == 0.0 {
            // Nobody sees the color of a light that is off.
            self.color.snap(color);
        }
        let (strength, a) = self.strength.step(now, reduce_motion);
        let (x, b) = self.x.step(now, reduce_motion);
        let (y, c) = self.y.step(now, reduce_motion);
        let (press, d) = self.press.step(now, reduce_motion);
        let (color, e) = self.color.step(now, reduce_motion);
        LitFrame {
            strength: strength.clamp(0.0, 1.0),
            middle: (x, y),
            press: press.clamp(0.0, 1.0),
            color,
            moving: a || b || c || d || e,
        }
    }
}

/// Where the round light is painted for a control at `bounds`.
fn light_bounds(bounds: Bounds<Pixels>, middle: (f32, f32)) -> Bounds<Pixels> {
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let (wide, high) = ((w * 1.7).max(h * 2.2).min(620.0), h * 2.6);
    Bounds {
        origin: point(
            bounds.origin.x + px(w * middle.0 - wide * 0.5),
            bounds.origin.y + px(h * middle.1 - high * 0.5),
        ),
        size: size(px(wide), px(high)),
    }
}

/// Gives `el` a light that comes up under the pointer from the lower left. `el` needs `relative()`
/// and a `RING` border; add its words after this, so they are drawn on top.
fn lit(
    el: Stateful<Div>,
    radius: f32,
    glow: Hsla,
    rest: f32,
    theme: &KinoTheme,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let state = window.use_keyed_state("light", cx, |_, _| Lit::new(rest, glow));
    let reduce_motion = motion_reduced(cx);
    let (frame, place) = state.update(cx, |lit, _| {
        let frame = lit.step(rest, glow, crate::motion::now(), reduce_motion);
        (frame, lit.bounds.clone())
    });
    if frame.moving {
        window.request_animation_frame();
    }
    let picture = (frame.strength > 0.004)
        .then(|| light_picture(frame.color, window, cx))
        .flatten();
    let middle = frame.middle;
    let fill = div().absolute().inset(px(-RING));
    el.child(
        fill.opacity(frame.strength * light_strength(theme)).child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    place.set(bounds);
                    if let Some(picture) = picture {
                        let corners = Corners::all(px(radius));
                        let light = light_bounds(bounds, middle);
                        // Leave out the picture's clear rim: at its very edge the graphics card
                        // would mix in the picture stored next to it.
                        let rim = 2.0 / LIGHT_SIDE as f32;
                        let inner = Bounds {
                            origin: point(
                                light.origin.x + light.size.width * rim,
                                light.origin.y + light.size.height * rim,
                            ),
                            size: light.size.map(|side| side * (1.0 - 2.0 * rim)),
                        };
                        let shown = bounds.intersect(&inner);
                        let _ = window.paint_image(shown, light, corners, picture, 0, false);
                    }
                },
            )
            .size_full(),
        ),
    )
    .child(
        div()
            .absolute()
            .inset(px(-RING))
            .rounded(px(radius))
            .bg(hexa(0xffffff1f).opacity(frame.press)),
    )
    .on_hover({
        let state = state.clone();
        move |over, window, cx| {
            let at = window.mouse_position();
            state.update(cx, |lit, cx| {
                lit.hovered = *over;
                lit.pressed &= *over;
                lit.pointer = Some(at);
                cx.notify();
            });
        }
    })
    .on_mouse_move({
        let state = state.clone();
        move |event: &MouseMoveEvent, _, cx| {
            state.update(cx, |lit, cx| {
                lit.pointer = Some(event.position);
                // A light on its way asks for its own frames.
                if lit.hovered && !lit.x.is_moving() && !lit.y.is_moving() && !reduce_motion {
                    cx.notify();
                }
            });
        }
    })
    .on_mouse_down(MouseButton::Left, {
        let state = state.clone();
        move |_, _, cx| press(&state, true, cx)
    })
    .on_mouse_up(MouseButton::Left, {
        let state = state.clone();
        move |_, _, cx| press(&state, false, cx)
    })
    .on_mouse_up_out(MouseButton::Left, move |_, _, cx| press(&state, false, cx))
}

fn press(state: &gpui::Entity<Lit>, down: bool, cx: &mut App) {
    state.update(cx, |lit, cx| {
        if lit.pressed != down {
            lit.pressed = down;
            cx.notify();
        }
    });
}

// ---------------------------------------------------------------------------
// Button
// ---------------------------------------------------------------------------

/// How big a button is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonSize {
    /// 34 px high: inside a slab or a composer (Claude Code, Send).
    Small,
    /// 38 px high: the usual one (Settings, Play, Pause).
    Medium,
    /// 44 px high, bigger words: the main action of a screen.
    Large,
    /// At least 56 px high, full width, words on the left: one answer to a question.
    Answer,
}

impl ButtonSize {
    /// Height, side padding, words, corner radius.
    fn numbers(self) -> (f32, f32, f32, f32) {
        match self {
            Self::Small => (34.0, 12.0, 14.0, 10.0),
            Self::Medium => (38.0, 16.0, 14.0, 12.0),
            Self::Large => (44.0, 20.0, 16.0, 12.0),
            Self::Answer => (56.0, 18.0, 18.0, 14.0),
        }
    }
}

type Click = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A button of the cinema look; made by [`button`].
#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    theme: Rc<KinoTheme>,
    size: ButtonSize,
    mark: Option<AnyElement>,
    icon: Option<&'static str>,
    glow: Hsla,
    lit: f32,
    wide: bool,
    width: Option<f32>,
    quiet: bool,
    disabled: bool,
    spoken: Option<SharedString>,
    on_click: Option<Click>,
}

/// A button with its words in full. It lights up from inside under the pointer, shows a ring when
/// reached by keyboard, and Enter or Space press it.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    theme: &KinoTheme,
) -> Button {
    Button {
        id: id.into(),
        label: label.into(),
        theme: Rc::new(*theme),
        size: ButtonSize::Medium,
        mark: None,
        icon: None,
        glow: hex(REST_GLOW),
        lit: 0.0,
        wide: false,
        width: None,
        quiet: false,
        disabled: false,
        spoken: None,
        on_click: None,
    }
}

impl Button {
    pub fn size(mut self, size: ButtonSize) -> Self {
        self.size = size;
        self
    }

    /// One answer to a question: full width, words on the left, lightly lit at rest.
    pub fn answer(mut self) -> Self {
        self.size = ButtonSize::Answer;
        self.wide = true;
        self.lit = 0.5;
        self
    }

    /// A filled mark before the words: SVG path data on a 24 x 24 grid.
    pub fn icon(mut self, path: &'static str) -> Self {
        self.icon = Some(path);
        self
    }

    /// Any element before the words (an app's logo). It wins over `icon`.
    pub fn mark(mut self, mark: impl IntoElement) -> Self {
        self.mark = Some(mark.into_any_element());
        self
    }

    /// The color of its light: the color of what the window is doing now. A new color fades in.
    pub fn glow(mut self, color: Hsla) -> Self {
        self.glow = color;
        self
    }

    /// How strong the light is with no pointer near (0 to 1). 0 unless this is the main action.
    pub fn lit(mut self, strength: f32) -> Self {
        self.lit = strength.clamp(0.0, 1.0);
        self
    }

    /// Fills the width of its parent.
    pub fn wide(mut self) -> Self {
        self.wide = true;
        self
    }

    /// A fixed width, for a label that changes (Play and Pause).
    pub fn width(mut self, px: f32) -> Self {
        self.width = Some(px);
        self
    }

    /// No fill at rest: for the buttons of a group that share one slab.
    pub fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }

    /// Cannot be pressed now: dimmed, no light, skipped by the keyboard.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// What a screen reader says, when the words on the button are not enough.
    pub fn spoken(mut self, label: impl Into<SharedString>) -> Self {
        self.spoken = Some(label.into());
        self
    }

    pub fn on_click(
        mut self,
        click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(click));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let (height, pad, words, radius) = self.size.numbers();
        let answer = self.size == ButtonSize::Answer;
        let ink = ink(&theme).opacity(if self.disabled { 0.5 } else { 1.0 });
        let fill = match (self.quiet, self.disabled) {
            (true, _) => transparent_black(),
            (_, true) => soft_fill(&theme).opacity(0.5),
            _ => soft_fill(&theme),
        };
        let mark = self.mark.or_else(|| {
            self.icon
                .map(|d| path_mark(d, words + 2.0, ink).into_any_element())
        });

        let el = div()
            .id(self.id.clone())
            .relative()
            .flex()
            .items_center()
            .gap(px(8.0))
            .min_h(px(height))
            .px(px(pad - RING))
            .rounded(px(radius))
            .border_2()
            .border_color(outline(&theme))
            .bg(fill)
            .text_color(ink)
            .text_size(px(words))
            .line_height(gpui::relative(1.3))
            .font_weight(FontWeight::SEMIBOLD)
            .role(Role::Button)
            .aria_label(self.spoken.unwrap_or_else(|| self.label.clone()));
        let el = if answer {
            el.justify_start().py(px(10.0))
        } else {
            el.justify_center().whitespace_nowrap()
        };
        let el = match self.width {
            Some(width) => el.w(px(width)).flex_shrink_0(),
            None if self.wide => el.w_full(),
            None => el.flex_shrink_0(),
        };
        if self.disabled {
            return el.children(mark).child(self.label);
        }

        let el = el
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(move |s| s.border_color(ink));
        let el = window.with_element_namespace(self.id, |window| {
            lit(el, radius, self.glow, self.lit, &theme, window, cx)
        });
        // An answer takes the lines it needs; the words of the others stay on one.
        let words = if answer {
            div().flex_1().min_w_0()
        } else {
            div()
        };
        let el = el.children(mark).child(words.child(self.label));
        match self.on_click {
            Some(click) => el.on_click(move |event, window, cx| {
                cx.stop_propagation();
                click(event, window, cx);
            }),
            None => el,
        }
    }
}

/// Any clickable box that lights up from inside like a button; made by [`lit_box`].
#[derive(IntoElement)]
pub struct LitBox {
    key: ElementId,
    el: Stateful<Div>,
    radius: f32,
    glow: Hsla,
    rest: f32,
    theme: Rc<KinoTheme>,
    inner: AnyElement,
}

/// Lights `el` from inside under the pointer, with `inner` drawn over the light and out to the
/// box's edges. `rest` is how strong the light is with no pointer near. Give `el` its size, fill,
/// role and click; it is reached by keyboard and shows the same ring as a button.
pub fn lit_box(
    key: impl Into<ElementId>,
    el: Stateful<Div>,
    radius: f32,
    glow: Hsla,
    rest: f32,
    theme: &KinoTheme,
    inner: impl IntoElement,
) -> LitBox {
    LitBox {
        key: key.into(),
        el,
        radius,
        glow,
        rest,
        theme: Rc::new(*theme),
        inner: inner.into_any_element(),
    }
}

impl RenderOnce for LitBox {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let ring = ink(&self.theme);
        let el = self
            .el
            .relative()
            .rounded(px(self.radius))
            .border_2()
            .border_color(transparent_black())
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(move |s| s.border_color(ring));
        let (radius, glow, rest, theme) = (self.radius, self.glow, self.rest, self.theme);
        window
            .with_element_namespace(self.key, |window| {
                lit(el, radius, glow, rest, &theme, window, cx)
            })
            .child(div().absolute().inset(px(-RING)).child(self.inner))
    }
}

// ---------------------------------------------------------------------------
// Marks from SVG path data
// ---------------------------------------------------------------------------

/// One step of a path on the 24 x 24 grid.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stroke {
    Move(f32, f32),
    Line(f32, f32),
    Curve([f32; 6]),
    Close,
}

/// Most marks kept parsed. The app draws far fewer; past it the memory starts over.
const MARKS_MAX: usize = 64;

thread_local! {
    static MARKS: RefCell<HashMap<&'static str, Rc<Vec<Stroke>>>> = RefCell::new(HashMap::new());
}

/// The steps of `d`, parsed the first time and kept.
fn mark_steps(d: &'static str) -> Rc<Vec<Stroke>> {
    MARKS.with(|marks| {
        let mut marks = marks.borrow_mut();
        if marks.len() >= MARKS_MAX && !marks.contains_key(d) {
            marks.clear();
        }
        marks
            .entry(d)
            .or_insert_with(|| Rc::new(parse_mark(d)))
            .clone()
    })
}

fn parse_mark(d: &str) -> Vec<Stroke> {
    use usvg::tiny_skia_path::PathSegment;
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\"><path d=\"{d}\"/></svg>"
    );
    let Ok(tree) = usvg::Tree::from_str(&svg, &usvg::Options::default()) else {
        return Vec::new();
    };
    let mut steps = Vec::new();
    for node in tree.root().children() {
        let usvg::Node::Path(path) = node else {
            continue;
        };
        let mut last = (0.0, 0.0);
        for segment in path.data().segments() {
            match segment {
                PathSegment::MoveTo(p) => {
                    steps.push(Stroke::Move(p.x, p.y));
                    last = (p.x, p.y);
                }
                PathSegment::LineTo(p) => {
                    steps.push(Stroke::Line(p.x, p.y));
                    last = (p.x, p.y);
                }
                PathSegment::QuadTo(c, p) => {
                    // The same curve with two handles.
                    let near = |from: f32, handle: f32| from + (handle - from) * 2.0 / 3.0;
                    steps.push(Stroke::Curve([
                        near(last.0, c.x),
                        near(last.1, c.y),
                        near(p.x, c.x),
                        near(p.y, c.y),
                        p.x,
                        p.y,
                    ]));
                    last = (p.x, p.y);
                }
                PathSegment::CubicTo(a, b, p) => {
                    steps.push(Stroke::Curve([a.x, a.y, b.x, b.y, p.x, p.y]));
                    last = (p.x, p.y);
                }
                PathSegment::Close => steps.push(Stroke::Close),
            }
        }
    }
    steps
}

/// A filled mark from SVG path data on a 24 x 24 grid, drawn `side` px big in `color`.
pub fn path_mark(d: &'static str, side: f32, color: Hsla) -> Div {
    let steps = mark_steps(d);
    div().size(px(side)).flex_shrink_0().child(
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let scale = side / 24.0;
                let at = |x: f32, y: f32| {
                    point(
                        bounds.origin.x + px(x * scale),
                        bounds.origin.y + px(y * scale),
                    )
                };
                let mut path = PathBuilder::fill();
                for step in steps.iter() {
                    match *step {
                        Stroke::Move(x, y) => path.move_to(at(x, y)),
                        Stroke::Line(x, y) => path.line_to(at(x, y)),
                        Stroke::Curve([ax, ay, bx, by, x, y]) => {
                            path.cubic_bezier_to(at(x, y), at(ax, ay), at(bx, by));
                        }
                        Stroke::Close => path.close(),
                    }
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            },
        )
        .size_full(),
    )
}

// ---------------------------------------------------------------------------
// Choices
// ---------------------------------------------------------------------------

type Pick = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// A row of choices with one picked; made by [`choice_row`].
#[derive(IntoElement)]
pub struct ChoiceRow {
    id: ElementId,
    spoken: SharedString,
    options: Vec<SharedString>,
    picked: usize,
    theme: Rc<KinoTheme>,
    height: f32,
    words: f32,
    glow: Hsla,
    on_pick: Option<Pick>,
}

/// Choices side by side in one slab, all the same width. A marker shows the picked one and slides
/// to the next pick. `spoken` names the question for a screen reader ("Shape"). The labels of one
/// row must differ.
pub fn choice_row<L: Into<SharedString>>(
    id: impl Into<ElementId>,
    spoken: impl Into<SharedString>,
    options: impl IntoIterator<Item = L>,
    picked: usize,
    theme: &KinoTheme,
) -> ChoiceRow {
    ChoiceRow {
        id: id.into(),
        spoken: spoken.into(),
        options: options.into_iter().map(Into::into).collect(),
        picked,
        theme: Rc::new(*theme),
        height: 52.0,
        words: 16.0,
        glow: hex(REST_GLOW),
        on_pick: None,
    }
}

impl ChoiceRow {
    /// 40 px high with 14 px words, for tight places.
    pub fn compact(mut self) -> Self {
        (self.height, self.words) = (40.0, 14.0);
        self
    }

    /// The color of the light under the pointer.
    pub fn glow(mut self, color: Hsla) -> Self {
        self.glow = color;
        self
    }

    /// Called with the place of the option that was clicked, unless it was already picked.
    pub fn on_pick(mut self, pick: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_pick = Some(Rc::new(pick));
        self
    }
}

impl RenderOnce for ChoiceRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let ink = ink(&theme);
        let marker = marker_fill(self.glow, &theme);
        let (inset, radius) = (4.0, 10.0);
        let pill = move || div().size_full().rounded(px(radius)).bg(marker);
        let (thumb, collector) = sliding_thumb("choice-marker", move |_| pill().into_any_element());
        let row = slab(SlabTone::Shade, &theme)
            .id(self.id.clone())
            .relative()
            .flex()
            .w_full()
            .h(px(self.height))
            .p(px(inset))
            .rounded(px(radius + inset))
            .role(Role::RadioGroup)
            .aria_label(self.spoken)
            .child(thumb);
        let row = window.with_element_namespace(self.id, |window| {
            self.options
                .into_iter()
                .enumerate()
                .fold(row, |row, (i, label)| {
                    let picked = i == self.picked;
                    let el = div()
                        .id(label.clone())
                        .relative()
                        .flex_1()
                        .h_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .px(px(8.0))
                        .rounded(px(radius))
                        .border_2()
                        .border_color(transparent_black())
                        .text_color(ink)
                        .text_size(px(self.words))
                        .font_weight(FontWeight::SEMIBOLD)
                        .whitespace_nowrap()
                        .cursor_pointer()
                        .role(Role::RadioButton)
                        .aria_label(label.clone())
                        .aria_selected(picked)
                        .tab_index(0)
                        .focus_visible(move |s| s.border_color(ink))
                        .when(picked, |el| {
                            el.child(div().absolute().inset(px(-RING)).child(slide_probe(pill())))
                        });
                    let el = window.with_element_namespace(label.clone(), |window| {
                        lit(el, radius, self.glow, 0.0, &theme, window, cx)
                    });
                    let el = el.child(div().child(label));
                    row.child(match self.on_pick.clone() {
                        Some(pick) => el.on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            if !picked {
                                tap(Tap::Align, cx);
                                pick(i, window, cx);
                            }
                        }),
                        None => el,
                    })
                })
        });
        row.child(collector)
    }
}

// ---------------------------------------------------------------------------
// Boxes
// ---------------------------------------------------------------------------

/// What a slab is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlabTone {
    /// Darkens the field: composers, groups of buttons, choice rows.
    Shade,
    /// Lifts off the field: tiles and rows (white 11%).
    Veil,
}

/// A translucent box with 16 px corners. Set your own radius, size and padding after it.
pub fn slab(tone: SlabTone, theme: &KinoTheme) -> Div {
    let fill = match tone {
        SlabTone::Shade => theme.boxes.shade,
        SlabTone::Veil => theme.boxes.veil,
    };
    div()
        .rounded(px(16.0))
        .bg(fill)
        .border_1()
        .border_color(outline(theme))
}

/// What the person said, in a bubble with its tail corner at the lower right. Put it in a row that
/// ends on the right; it is at most 248 px wide.
pub fn bubble(words: impl IntoElement, theme: &KinoTheme) -> Div {
    div()
        .max_w(px(248.0))
        .px(px(14.0))
        .py(px(11.0))
        .rounded(px(16.0))
        .rounded_br(px(5.0))
        .bg(theme.boxes.bubble)
        .border_1()
        .border_color(outline(theme))
        .text_color(ink(theme))
        .text_size(px(15.0))
        .line_height(gpui::relative(1.4))
        .font_weight(FontWeight::MEDIUM)
        .child(words)
}

/// What the agent said: plain words on the field, no box.
pub fn reply(words: impl IntoElement, theme: &KinoTheme) -> Div {
    div()
        .text_color(ink(theme))
        .text_size(px(15.0))
        .line_height(gpui::relative(1.45))
        .font_weight(FontWeight::NORMAL)
        .child(words)
}

/// The place of the traffic pill in the window: left, top, width, height.
pub const TRAFFIC_PILL: (f32, f32, f32, f32) = (14.0, 14.0, 80.0, 34.0);

/// The pill behind the window's own close, minimize and zoom buttons, so they read on any picture.
/// Add it to the window's root; it takes no clicks. It is dark in both themes `over_picture`, and
/// on the light theme's pale field it is a box like the others there.
pub fn traffic_pill(theme: &KinoTheme, over_picture: bool) -> Div {
    let (left, top, width, height) = TRAFFIC_PILL;
    let pale = !over_picture && !theme.mode.is_dark();
    let (fill, edge) = if pale {
        (theme.boxes.soft, outline(theme))
    } else {
        (hexa(0x0b0d0ec4), hexa(0xffffff24))
    };
    div()
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(width))
        .h(px(height))
        .rounded(px(height / 2.0))
        .bg(fill)
        .border_1()
        .border_color(edge)
}

// ---------------------------------------------------------------------------
// Taps
// ---------------------------------------------------------------------------

/// Taps the trackpad once, for something that snapped or was picked. Never a sound. It does
/// nothing under Reduce Motion, in snapshot and drive runs, or when the person turned taps off
/// (`kino_platform::set_taps_wanted`). Returns whether macOS was asked.
pub fn tap(kind: Tap, cx: &App) -> bool {
    !motion_reduced(cx) && kino_platform::tap(kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_light_is_solid_in_the_middle_clear_at_the_rim_and_shared_by_near_colors() {
        assert_eq!(light_key(hex(0x5488ee)), light_key(hex(0x5589ed)));
        let pixels = light_pixels(light_key(hex(0x5688ee)));
        let alpha = |x: u32, y: u32| pixels[((y * LIGHT_SIDE + x) * 4 + 3) as usize];
        assert!(alpha(128, 128) > 250);
        assert_eq!(alpha(0, 128), 0);
        assert!(alpha(64, 128).abs_diff(127) < 6);
    }

    #[test]
    fn a_light_comes_from_the_lower_left_to_the_pointer_and_goes_home() {
        let mut lit = Lit::new(0.0, hex(REST_GLOW));
        lit.bounds.set(Bounds {
            origin: point(px(100.0), px(100.0)),
            size: size(px(200.0), px(40.0)),
        });
        lit.pointer = Some(point(px(250.0), px(120.0)));
        let mut now = crate::motion::now();
        let mut run = |lit: &mut Lit, over: bool, frames: u32| {
            lit.hovered = over;
            let mut last = lit.step(0.0, hex(REST_GLOW), now, false);
            for _ in 0..frames {
                now += std::time::Duration::from_millis(16);
                last = lit.step(0.0, hex(REST_GLOW), now, false);
            }
            last
        };
        let early = run(&mut lit, true, 3);
        assert!(early.strength < 0.3 && early.middle.0 < 0.3 && early.moving);
        let there = run(&mut lit, true, 60);
        assert!((there.middle.0 - 0.75).abs() < 0.01 && !there.moving);
        assert_eq!(there.strength, 1.0);
        let home = run(&mut lit, false, 60);
        assert_eq!((home.strength, home.middle), (0.0, LIGHT_HOME));
        assert!(!home.moving);
    }

    #[test]
    fn a_mark_is_read_once_from_path_data() {
        let play = "M7 4 L20 12 L7 20 Z";
        let steps = mark_steps(play);
        assert_eq!(steps[0], Stroke::Move(7.0, 4.0));
        assert_eq!(steps.last(), Some(&Stroke::Close));
        assert!(Rc::ptr_eq(&steps, &mark_steps(play)));
    }

    /// A button, a disabled button and a choice row that note what was pressed.
    struct Panel {
        pressed: Vec<String>,
        picked: usize,
    }

    impl Render for Panel {
        fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
            let theme = KinoTheme::dark();
            let sent = cx.listener(|panel, _: &ClickEvent, _, _| panel.pressed.push("send".into()));
            let stopped =
                cx.listener(|panel, _: &ClickEvent, _, _| panel.pressed.push("stop".into()));
            let pick = cx.listener(|panel, at: &usize, _, _| panel.picked = *at);
            div()
                .w(px(400.0))
                .child(button("send", "Send", &theme).wide().on_click(sent))
                .child(
                    button("off", "Stop", &theme)
                        .wide()
                        .disabled(true)
                        .on_click(stopped),
                )
                .child(
                    choice_row("shape", "Shape", ["Wide", "Tall"], self.picked, &theme)
                        .on_pick(move |at, window, cx| pick(&at, window, cx)),
                )
        }
    }

    #[gpui::test]
    fn buttons_and_choices_answer_the_mouse_and_the_keyboard(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| cx.set_reduce_motion(true));
        let (panel, cx) = cx.add_window_view(|_, _| Panel {
            pressed: Vec::new(),
            picked: 0,
        });
        let click = |x: f32, y: f32, cx: &mut gpui::VisualTestContext| {
            cx.simulate_click(point(px(x), px(y)), gpui::Modifiers::default());
        };
        click(200.0, 19.0, cx);
        click(200.0, 57.0, cx);
        panel.read_with(cx, |panel, _| assert_eq!(panel.pressed, ["send"]));
        click(300.0, 100.0, cx);
        panel.read_with(cx, |panel, _| assert_eq!(panel.picked, 1));
        // The disabled button is skipped: after Send, Tab reaches the first choice.
        cx.update(|window, cx| {
            window.blur(cx);
            window.focus_next(cx);
            window.focus_next(cx);
        });
        cx.simulate_keystrokes("enter");
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").expect("enter"),
        });
        panel.read_with(cx, |panel, _| {
            assert_eq!((panel.picked, panel.pressed.len()), (0, 1));
        });
    }
}
