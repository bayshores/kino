//! The shared parts of the cinema look: buttons that light up from inside, choices with a marker
//! that slides, translucent slabs, chat bubbles and the pill behind the window's traffic lights.
//!
//! How a lit box works, in one frame:
//! 1. `lit` keeps a small `Lit` state per control: how strong its light is and where it sits.
//! 2. The light is one soft round picture per color (`light_picture`), built once and kept. It is
//!    painted inside the control and clipped by the control's rounded corners.
//! 3. The pointer only moves the light. No box ever changes its place or size.
//!
//! What kino does is told by how strong a light is, never by its color. Only trouble and
//! recording have a color of their own.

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

use crate::motion::{
    MotionSpec, SizeAxis, SoftColor, SoftValue, ease_size, motion_reduced, slide_probe,
    sliding_thumb, tween_on,
};
use crate::theme::{KinoTheme, hex, hexa};

pub use kino_platform::Tap;

/// kino's one light on the dark theme: silver.
pub(crate) const SILVER: u32 = 0xd6e4f2;
/// The same light on the light theme, deep enough to be seen on white.
pub(crate) const STEEL: u32 = 0x7d93aa;
/// Where a light waits before the pointer comes: below the lower left corner (fractions).
const LIGHT_HOME: (f32, f32) = (0.12, 1.1);
/// How long the wave of a press runs.
const PRESS_WAVE: std::time::Duration = std::time::Duration::from_millis(900);
/// Room kept inside every control for the keyboard focus ring.
const RING: f32 = 2.0;

// ---------------------------------------------------------------------------
// Colors
// ---------------------------------------------------------------------------

/// Words and marks at full strength.
pub fn ink(theme: &KinoTheme) -> Hsla {
    theme.fg0
}

/// The light of a button nobody gave a color.
pub(crate) fn rest_glow(theme: &KinoTheme) -> Hsla {
    hex(if theme.mode.is_dark() { SILVER } else { STEEL })
}

/// The fill of a resting button.
pub fn soft_fill(theme: &KinoTheme) -> Hsla {
    theme.boxes.soft
}

/// The marker of the picked option: the row's own glow, or the solid fill of the macOS settings.
pub(crate) fn marker_fill(glow: Hsla, theme: &KinoTheme) -> Hsla {
    if theme.increase_contrast || theme.reduce_transparency || !theme.mode.is_dark() {
        return theme.boxes.marker;
    }
    glow.opacity(0.22)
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
    if theme.mode.is_dark() { 0.3 } else { 0.5 }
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

/// A soft round tone that is solid in the middle and gone at the edges of the box it fills. It
/// darkens what lies behind words, with no border to see.
pub(crate) fn soft_shade(color: Hsla, strength: f32) -> impl IntoElement + use<> {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            if let Some(shade) = light_picture(color, window, cx) {
                // Its outermost pixels mix with whatever picture lies next to it in memory, which
                // shows as a thin line: they are left out.
                let texel = bounds.size.width.max(bounds.size.height) / LIGHT_SIDE as f32;
                let picture = bounds.dilate(texel);
                window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                    let _ =
                        window.paint_image(picture, picture, Corners::default(), shade, 0, false);
                });
            }
        },
    )
    .absolute()
    .inset_0()
    .opacity(strength)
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
    /// Where the light waits.
    home: (f32, f32),
    /// When and where (fractions) the last press hit.
    hit: Option<(Instant, [f32; 2])>,
    passing: Rc<RefCell<crate::lens::Passing>>,
}

/// What to draw of a `Lit` in one frame.
struct LitFrame {
    strength: f32,
    middle: (f32, f32),
    press: f32,
    /// How far the wave of the last press has run, 0 to 1.
    wave: ([f32; 2], f32),
    color: Hsla,
    moving: bool,
}

impl Lit {
    fn new(rest: f32, color: Hsla, home: (f32, f32)) -> Self {
        Self {
            strength: SoftValue::fade(rest, MotionSpec::HOVER),
            x: SoftValue::new(home.0, MotionSpec::HOVER),
            y: SoftValue::new(home.1, MotionSpec::HOVER),
            press: SoftValue::fade(0.0, MotionSpec::PRESS_OUT),
            color: SoftColor::new(color, MotionSpec::LIGHT),
            hovered: false,
            pressed: false,
            pointer: None,
            bounds: Rc::new(Cell::new(Bounds::default())),
            home,
            hit: None,
            passing: Rc::default(),
        }
    }

    /// `at` as fractions of the control.
    fn place_of(&self, at: Point<Pixels>) -> [f32; 2] {
        let bounds = self.bounds.get();
        let part = |at: Pixels, from: Pixels, len: Pixels| {
            (f32::from(at - from) / f32::from(len).max(1.0)).clamp(0.0, 1.0)
        };
        [
            part(at.x, bounds.origin.x, bounds.size.width),
            part(at.y, bounds.origin.y, bounds.size.height),
        ]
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
            _ => self.home,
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
        let (x, y) = if reduce_motion { self.home } else { self.aim() };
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
        let wave = match self.hit.filter(|_| !reduce_motion) {
            Some((since, at)) => {
                let age = now.saturating_duration_since(since).as_secs_f32();
                (at, (age / PRESS_WAVE.as_secs_f32()).min(1.0))
            }
            None => ([0.5; 2], 1.0),
        };
        if wave.1 >= 1.0 {
            self.hit = None;
        }
        LitFrame {
            wave,
            strength: strength.clamp(0.0, 1.0),
            middle: (x, y),
            press: press.clamp(0.0, 1.0),
            color,
            moving: a || b || c || d || e || wave.1 < 1.0,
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

/// The light's state for this frame, with the box it was drawn in.
fn step_light(
    rest: f32,
    glow: Hsla,
    home: (f32, f32),
    window: &mut Window,
    cx: &mut App,
) -> (gpui::Entity<Lit>, LitFrame) {
    let state = window.use_keyed_state("light", cx, |_, _| Lit::new(rest, glow, home));
    let reduce_motion = motion_reduced(cx);
    let frame = state.update(cx, |lit, _| {
        lit.step(rest, glow, crate::motion::now(), reduce_motion)
    });
    if frame.moving {
        window.request_animation_frame();
    }
    (state, frame)
}

/// Gives `el` the material of a button (`lens.rs`). The light runs to the
/// pointer and a press sends a wave out from where it hit. `body` is how much of the glass shows
/// at rest. Add the words after this, so they are drawn on top.
#[allow(clippy::too_many_arguments)]
fn glass(
    el: Stateful<Div>,
    radius: f32,
    glow: Hsla,
    (rest, body): (f32, f32),
    live: bool,
    theme: &KinoTheme,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let home = (crate::lens::HOME, 1.0);
    let (state, frame) = step_light(rest, glow, home, window, cx);
    if !live {
        state.update(cx, |lit, _| lit.hovered = false);
    }
    let (place, passing) = {
        let lit = state.read(cx);
        (lit.bounds.clone(), lit.passing.clone())
    };
    let look = crate::lens::Look {
        color: frame.color,
        rest: theme.boxes.soft,
        light: (frame.strength + frame.press * 0.12).min(1.0),
        middle: frame.middle.0,
        press: frame.wave,
        dark: theme.mode.is_dark(),
        body,
    };
    let moving = frame.moving;
    // Under the pointer it throws some light on what lies around it, closer in while pressed.
    let full = ((frame.strength - 0.65) / 0.35).clamp(0.0, 1.0);
    let spill = gpui::BoxShadow {
        color: frame.color.opacity(full * (0.24 + 0.14 * frame.press)),
        offset: point(px(0.0), px(0.0)),
        blur_radius: px(24.0 - 12.0 * frame.press),
        spread_radius: px(-2.0),
        inset: false,
    };
    let el = el
        .when(full > 0.0 && theme.mode.is_dark(), |el| {
            el.shadow(vec![spill])
        })
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    place.set(bounds);
                    let mut passing = passing.borrow_mut();
                    crate::lens::paint(&look, bounds, radius, moving, &mut passing, window, cx);
                },
            )
            .absolute()
            .inset(px(-RING)),
        );
    if live {
        follow_pointer(el, &state, cx)
    } else {
        el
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
    let (state, frame) = step_light(rest, glow, LIGHT_HOME, window, cx);
    let place = state.read(cx).bounds.clone();
    let picture = (frame.strength > 0.004)
        .then(|| light_picture(frame.color, window, cx))
        .flatten();
    let middle = frame.middle;
    let fill = div().absolute().inset(px(-RING));
    let el = el
        .child(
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
        );
    follow_pointer(el, &state, cx)
}

/// Tells the light of `el` where the pointer is and when it presses. As `Reach::control`, a mouse
/// click leaves the keyboard where it was, so the next Space or Enter goes to the note being
/// typed and does not press this again.
fn follow_pointer(el: Stateful<Div>, state: &gpui::Entity<Lit>, cx: &App) -> Stateful<Div> {
    let reduce_motion = motion_reduced(cx);
    let state = state.clone();
    el.on_hover({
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
        move |event, window, cx| {
            window.prevent_default();
            let at = event.position;
            state.update(cx, |lit, _| {
                lit.hit = Some((crate::motion::now(), lit.place_of(at)));
            });
            press(&state, true, cx);
        }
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
            Self::Small => (34.0, 13.0, 14.0, 17.0),
            Self::Medium => (38.0, 18.0, 14.0, 19.0),
            Self::Large => (44.0, 24.0, 16.0, 22.0),
            Self::Answer => (56.0, 20.0, 18.0, 20.0),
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
    /// Folded to its mark: the words are away.
    folded: Option<bool>,
    /// A title with a menu under it, and whether that is open.
    menu: Option<bool>,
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
        glow: rest_glow(theme),
        lit: 0.0,
        wide: false,
        width: None,
        quiet: false,
        disabled: false,
        folded: None,
        menu: None,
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

    /// The color of its light, for the two buttons that need one: red for a problem and for
    /// recording. A new color fades in.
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

    /// Swaps between its words and its mark: the words fold away while the mark opens.
    pub fn folded(mut self, folded: bool) -> Self {
        self.folded = Some(folded);
        self
    }

    /// A title that opens a menu: words on the left, cut when they are too long.
    pub fn menu(mut self, open: bool) -> Self {
        self.menu = Some(open);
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

/// The words of one button between frames.
struct Words {
    label: SharedString,
    /// The words before these, while they leave.
    old: Option<SharedString>,
    /// 0 = the old words, 1 = these.
    swap: SoftValue,
    width: SoftValue,
    /// 0 = cannot be pressed, 1 = ready.
    ready: SoftValue,
}

/// How long new words take to come in, with the button's new width.
const WORDS_SWAP: std::time::Duration = std::time::Duration::from_millis(480);

/// Two labels that differ only in their numbers: a time or a percentage that counts.
fn same_but_numbers(a: &str, b: &str) -> bool {
    let rest = |s: &str| -> String { s.chars().filter(|c| !c.is_ascii_digit()).collect() };
    a.len().abs_diff(b.len()) <= 2 && rest(a) == rest(b)
}

/// How wide `label` is in a button's type.
fn label_width(label: &SharedString, size: f32, window: &Window) -> f32 {
    let mut font = window.text_style().font();
    font.weight = FontWeight::MEDIUM;
    let run = gpui::TextRun {
        len: label.len(),
        font,
        color: transparent_black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(label.clone(), px(size), &[run], None);
    f32::from(line.width)
}

/// The words of a button on one line. New words fade in as the old ones leave, and with `eases`
/// the room they take glides to its new width.
fn swapping_words(state: &mut Words, still: bool, eases: bool, window: &mut Window) -> Div {
    let now = crate::motion::now();
    let (swap, a) = state.swap.step(now, still);
    let (width, b) = state.width.step(now, still);
    if a || b {
        window.request_animation_frame();
    }
    if !a {
        state.old = None;
    }
    let (out, out_y, within, in_y) = crate::motion::text_swap_phases(swap);
    let new = div()
        .relative()
        .whitespace_nowrap()
        .when(a, |new| new.opacity(within).top(px(in_y)))
        .child(state.label.clone());
    let old = state.old.clone().map(|old| {
        div().absolute().inset_0().flex().justify_center().child(
            div()
                .flex_shrink_0()
                .relative()
                .whitespace_nowrap()
                .opacity(out)
                .top(px(out_y))
                .child(old),
        )
    });
    div()
        .relative()
        .flex()
        .justify_center()
        .when(b && eases, |room| room.w(px(width)))
        .children(old)
        .child(new.flex_shrink_0())
}

impl RenderOnce for Button {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let (height, pad, words, radius) = self.size.numbers();
        let answer = self.size == ButtonSize::Answer;
        let still = motion_reduced(cx);
        let titled = self.menu.is_some();
        let (label, ready) = window.with_element_namespace(self.id.clone(), |window| {
            let on = if self.disabled { 0.0 } else { 1.0 };
            let state = window.use_keyed_state("words", cx, |_, _| Words {
                label: self.label.clone(),
                old: None,
                swap: SoftValue::fade(1.0, WORDS_SWAP),
                width: SoftValue::new(0.0, WORDS_SWAP),
                ready: SoftValue::fade(on, MotionSpec::REVEAL),
            });
            let eases = !self.wide && self.width.is_none() && !answer;
            state.update(cx, |state, _| {
                let now = crate::motion::now();
                if state.label != self.label {
                    if !same_but_numbers(&state.label, &self.label) {
                        if eases && !state.width.is_moving() {
                            state.width.snap(label_width(&state.label, words, window));
                        }
                        state
                            .width
                            .set(label_width(&self.label, words, window), now);
                        state.old = Some(state.label.clone());
                        state.swap.snap(0.0);
                        state.swap.set(1.0, now);
                    }
                    state.label = self.label.clone();
                }
                state.ready.set(on, now);
                let ready = state.ready.sample(window, still);
                let label = if answer || titled {
                    div().child(self.label.clone())
                } else {
                    swapping_words(state, still, eases, window)
                };
                (label, ready)
            })
        });
        let ink = ink(&theme).opacity(0.5 + 0.5 * ready);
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
            .text_color(ink)
            .text_size(px(words))
            .line_height(gpui::relative(1.3))
            .font_weight(FontWeight::MEDIUM)
            .role(Role::Button)
            .aria_label(self.spoken.unwrap_or_else(|| self.label.clone()));
        let el = if answer {
            el.justify_start().py(px(10.0))
        } else if let Some(open) = self.menu {
            el.justify_start().min_w_0().aria_expanded(open)
        } else {
            el.justify_center().whitespace_nowrap()
        };
        let el = match self.width {
            Some(width) => el.w(px(width)).flex_shrink_0(),
            None if self.wide => el.w_full(),
            // A long title is cut inside its box.
            None if titled => el.max_w_full(),
            None => el.flex_shrink_0(),
        };
        let live = !self.disabled;
        let el = el.when(live, |el| {
            el.cursor_pointer()
                .tab_index(0)
                .focus_visible(move |s| s.border_color(ink))
        });
        let rest = if live { self.lit } else { 0.0 };
        let el = window.with_element_namespace(self.id, |window| {
            let body = if self.quiet { 0.0 } else { 1.0 };
            glass(
                el,
                radius,
                self.glow,
                (rest, body),
                live,
                &theme,
                window,
                cx,
            )
        });
        // An answer takes the lines it needs; the words of the others stay on one.
        let words = if answer {
            div().relative().flex_1().min_w_0().child(label)
        } else if titled {
            let title = crate::motion::text_swap("title", self.label.clone());
            div().relative().flex_1().min_w_0().truncate().child(title)
        } else {
            div().relative().child(label)
        };
        let el = match self.folded {
            Some(folded) => el.gap(px(0.0)).child(
                tween_on("fold", folded, move |t| {
                    let part = |from: f32| ((t - from) * 2.0).clamp(0.0, 1.0);
                    let words = words.opacity(1.0 - part(0.0));
                    let mark = div().opacity(part(0.5)).children(mark);
                    div()
                        .flex()
                        .items_center()
                        .when(t < 1.0, |el| {
                            el.child(ease_size("words-room", SizeAxis::Width, 1.0 - t, words))
                        })
                        .when(t > 0.0, |el| {
                            el.child(ease_size("mark-room", SizeAxis::Width, t, mark))
                        })
                })
                .duration(WORDS_SWAP),
            ),
            None => el.children(mark).child(words),
        };
        match self.on_click.filter(|_| live) {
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
            // reach: allow (the box handed in says what it is)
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
        glow: rest_glow(theme),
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
    /// Composers, groups of buttons, choice rows.
    Shade,
    /// Tiles and rows.
    Veil,
}

/// A box with 13 px corners. Set your own radius, size and padding after it.
pub fn slab(tone: SlabTone, theme: &KinoTheme) -> Div {
    let fill = match tone {
        SlabTone::Shade => theme.boxes.shade,
        SlabTone::Veil => theme.boxes.veil,
    };
    div()
        .rounded(px(13.0))
        .bg(fill)
        .border_1()
        .border_color(outline(theme))
}

/// What the person said, in a bubble. Put it in a row that
/// ends on the right; it is at most 248 px wide.
pub fn bubble(words: impl IntoElement, theme: &KinoTheme) -> Div {
    div()
        .max_w(px(248.0))
        .px(px(14.0))
        .py(px(11.0))
        .rounded(px(9.0))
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
pub const TRAFFIC_PILL: (f32, f32, f32, f32) = (14.0, 12.0, 80.0, 38.0);

/// The pill behind the window's own close, minimize and zoom buttons, so they read on any picture.
/// Add it to the window's root; it takes no clicks. It is dark in both themes `over_picture`, and
/// on the light theme's pale field it is a box like the others there.
pub fn traffic_pill(theme: &KinoTheme, over_picture: bool) -> Div {
    let (left, top, width, height) = TRAFFIC_PILL;
    let pale = !over_picture && !theme.mode.is_dark();
    let (fill, edge) = if pale {
        (theme.boxes.soft, outline(theme))
    } else {
        (hex(0x0e1319), outline(theme))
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
        assert_eq!(light_key(hex(0xd4e4f2)), light_key(hex(0xd5e5f1)));
        let pixels = light_pixels(light_key(hex(SILVER)));
        let alpha = |x: u32, y: u32| pixels[((y * LIGHT_SIDE + x) * 4 + 3) as usize];
        assert!(alpha(128, 128) > 250);
        assert_eq!(alpha(0, 128), 0);
        assert!(alpha(64, 128).abs_diff(127) < 6);
    }

    #[test]
    fn a_light_comes_from_the_lower_left_to_the_pointer_and_goes_home() {
        let mut lit = Lit::new(0.0, hex(SILVER), LIGHT_HOME);
        lit.bounds.set(Bounds {
            origin: point(px(100.0), px(100.0)),
            size: size(px(200.0), px(40.0)),
        });
        lit.pointer = Some(point(px(250.0), px(120.0)));
        let mut now = crate::motion::now();
        let mut run = |lit: &mut Lit, over: bool, frames: u32| {
            lit.hovered = over;
            let mut last = lit.step(0.0, hex(SILVER), now, false);
            for _ in 0..frames {
                now += std::time::Duration::from_millis(16);
                last = lit.step(0.0, hex(SILVER), now, false);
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

    /// A button, a disabled button, a choice row and a lit box that note what was pressed.
    struct Panel {
        /// Has the keyboard, as the note a person is writing does.
        note: gpui::FocusHandle,
        pressed: Vec<String>,
        picked: usize,
    }

    impl Render for Panel {
        fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
            let theme = KinoTheme::dark();
            let sent = cx.listener(|panel, _: &ClickEvent, _, _| panel.pressed.push("send".into()));
            let stopped =
                cx.listener(|panel, _: &ClickEvent, _, _| panel.pressed.push("stop".into()));
            let opened =
                cx.listener(|panel, _: &ClickEvent, _, _| panel.pressed.push("tile".into()));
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
                .child({
                    let tile = div().id("tile").w(px(400.0)).h(px(40.0)).on_click(opened);
                    lit_box("tile-light", tile, 9.0, ink(&theme), 0.0, &theme, div())
                })
                .child(div().w(px(9.0)).h(px(9.0)).track_focus(&self.note))
        }
    }

    #[gpui::test]
    fn buttons_and_choices_answer_the_mouse_and_the_keyboard(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| cx.set_reduce_motion(true));
        let (panel, cx) = cx.add_window_view(|_, cx| Panel {
            note: cx.focus_handle(),
            pressed: Vec::new(),
            picked: 0,
        });
        let click = |x: f32, y: f32, cx: &mut gpui::VisualTestContext| {
            cx.simulate_click(point(px(x), px(y)), gpui::Modifiers::default());
        };
        panel.update_in(cx, |panel, window, cx| window.focus(&panel.note, cx));
        click(200.0, 19.0, cx);
        click(200.0, 57.0, cx);
        panel.read_with(cx, |panel, _| assert_eq!(panel.pressed, ["send"]));
        click(300.0, 100.0, cx);
        panel.read_with(cx, |panel, _| assert_eq!(panel.picked, 1));
        // The mouse leaves the keyboard in the note being written.
        let writing = |cx: &mut gpui::VisualTestContext| {
            panel.update_in(cx, |panel, window, _| panel.note.is_focused(window))
        };
        assert!(writing(cx), "a choice took the keyboard");
        click(200.0, 150.0, cx);
        panel.read_with(cx, |panel, _| assert_eq!(panel.pressed, ["send", "tile"]));
        assert!(writing(cx), "a lit box took the keyboard");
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
            assert_eq!((panel.picked, panel.pressed.len()), (0, 2));
        });
    }
}
