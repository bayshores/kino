//! What the drawings on the Settings tiles do when the pointer comes onto their tile: each plays
//! once and stops. `settings_tiles` picks what a tile shows; here is how it looks at a moment of
//! its play, `None` being at rest.

use std::f32::consts::{PI, TAU};
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    AnyElement, App, Background, Bounds, Corners, Div, ElementId, FontWeight, Hsla, IntoElement,
    PathBuilder, Pixels, Point, RenderImage, RenderOnce, SharedString, Window, canvas, div, point,
    prelude::*, px, size,
};
use kino_schema::AppIcon;

use crate::motion::{lerp, motion_reduced};
use crate::settings::{TILE_PAD, TILE_RADIUS};
use crate::settings_tiles::{Inks, silver};
use crate::theme::{KinoTheme, hex};

/// Seconds since the play began; `None` at rest.
pub(crate) type Age = Option<f32>;

// ---------------------------------------------------------------------------
// Playing once
// ---------------------------------------------------------------------------

/// A play that starts when the pointer comes in and runs to its end, also when it leaves again.
#[derive(Default)]
struct Play {
    over: bool,
    since: Option<Instant>,
}

impl Play {
    fn step(&mut self, over: bool, secs: f32, now: Instant) -> Age {
        if over && !self.over && self.since.is_none() {
            self.since = Some(now);
        }
        self.over = over;
        let age = now.saturating_duration_since(self.since?).as_secs_f32();
        if age >= secs {
            self.since = None;
            return None;
        }
        Some(age)
    }
}

#[derive(IntoElement)]
struct Played {
    id: SharedString,
    over: bool,
    secs: f32,
    build: Box<dyn FnOnce(Age) -> AnyElement>,
}

impl RenderOnce for Played {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let play = window.use_keyed_state(ElementId::Name(self.id), cx, |_, _| Play::default());
        let over = self.over && !motion_reduced(cx);
        let age = play.update(cx, |play, _| {
            play.step(over, self.secs, crate::motion::now())
        });
        if age.is_some() {
            window.request_animation_frame();
        }
        (self.build)(age)
    }
}

/// Content that plays for `secs` each time the pointer comes onto it. It asks for frames only
/// while it plays, and stays at rest under Reduce Motion.
pub(crate) fn play_on_enter(
    id: impl Into<SharedString>,
    secs: f32,
    build: impl FnOnce(Age) -> AnyElement + 'static,
) -> impl IntoElement {
    let id = id.into();
    let pointer = ElementId::Name(format!("{id}-pointer").into());
    crate::motion::hover_tween(pointer, move |amount| Played {
        id,
        over: amount > 0.0,
        secs,
        build: Box::new(build),
    })
}

pub(crate) fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

// ---------------------------------------------------------------------------
// Drawing by hand
// ---------------------------------------------------------------------------

/// A place to draw, `w` by `h` with 0, 0 at its top left.
pub(crate) struct Pen<'a> {
    from: Point<Pixels>,
    pub(crate) w: f32,
    h: f32,
    window: &'a mut Window,
}

impl Pen<'_> {
    fn at(&self, x: f32, y: f32) -> Point<Pixels> {
        self.from + point(px(x), px(y))
    }

    pub(crate) fn block(
        &mut self,
        (x, y, w, h): (f32, f32, f32, f32),
        r: f32,
        fill: impl Into<Background>,
    ) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let area = Bounds::new(self.at(x, y), size(px(w), px(h)));
        let quad = gpui::fill(area, fill.into()).corner_radii(px(r.min(w / 2.0).min(h / 2.0)));
        self.window.paint_quad(quad);
    }

    fn shape(&mut self, path: PathBuilder, fill: impl Into<Background>) {
        if let Ok(path) = path.build() {
            self.window.paint_path(path, fill);
        }
    }

    pub(crate) fn polygon(&mut self, corners: &[(f32, f32)], fill: impl Into<Background>) {
        let points: Vec<_> = corners.iter().map(|(x, y)| self.at(*x, *y)).collect();
        let mut path = PathBuilder::fill();
        path.add_polygon(&points, true);
        self.shape(path, fill);
    }
}

pub(crate) fn drawing(h: f32, draw: impl FnOnce(&mut Pen) + 'static) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            draw(&mut Pen {
                from: bounds.origin,
                w: f32::from(bounds.size.width),
                h: f32::from(bounds.size.height),
                window,
            });
        },
    )
    .w_full()
    .h(px(h))
    .into_any_element()
}

// ---------------------------------------------------------------------------
// Theme
// ---------------------------------------------------------------------------

pub(crate) const THEME_SECS: f32 = 1.1;

/// Where the cut between dark and light is: out to the right, across to the left, and home.
fn cut_at(rest: f32, age: Age) -> f32 {
    const RIGHT: f32 = 1.12;
    const LEFT: f32 = -0.12;
    let Some(u) = age.map(|age| age / THEME_SECS) else {
        return rest;
    };
    if u < 0.35 {
        lerp(rest, RIGHT, ease(u / 0.35))
    } else if u < 0.7 {
        lerp(RIGHT, LEFT, ease((u - 0.35) / 0.35))
    } else {
        lerp(LEFT, rest, ease((u - 0.7) / 0.3))
    }
}

/// The corners of a rounded box, with enough points on each bend to look round.
pub(crate) fn rounded_corners(w: f32, h: f32, r: f32) -> Vec<(f32, f32)> {
    const BEND: usize = 6;
    let bends = [(w - r, r), (w - r, h - r), (r, h - r), (r, r)];
    let mut corners = Vec::new();
    for (i, (x, y)) in bends.into_iter().enumerate() {
        for step in 0..=BEND {
            let angle = (i as f32 - 1.0 + step as f32 / BEND as f32) * PI / 2.0;
            corners.push((x + r * angle.cos(), y + r * angle.sin()));
        }
    }
    corners
}

/// The part of a shape where `inside` is not negative; `inside` is a straight edge.
pub(crate) fn cut_off(
    corners: &[(f32, f32)],
    inside: impl Fn((f32, f32)) -> f32,
) -> Vec<(f32, f32)> {
    let mut kept = Vec::new();
    for (i, &to) in corners.iter().enumerate() {
        let from = corners[(i + corners.len() - 1) % corners.len()];
        let (a, b) = (inside(from), inside(to));
        if (a < 0.0) != (b < 0.0) {
            let t = a / (a - b);
            kept.push((lerp(from.0, to.0, t), lerp(from.1, to.1, t)));
        }
        if b >= 0.0 {
            kept.push(to);
        }
    }
    kept
}

/// Dark on the left, light on the right of a leaning cut.
pub(crate) fn theme_halves(rest: f32, h: f32, age: Age) -> AnyElement {
    drawing(h, move |pen| {
        let (w, h) = (pen.w, pen.h);
        let cut = cut_at(rest, age);
        let right_of = move |(x, y): (f32, f32)| x - w * (cut + 0.08 - 0.16 * y / h);
        let whole = rounded_corners(w, h, 8.0);
        let light = cut_off(&whole, right_of);
        let dark = cut_off(&whole, |at| -right_of(at));
        if light.len() > 2 {
            pen.polygon(&light, silver(0xf4f9ff, 0xa9bacb));
        }
        if dark.len() > 2 {
            pen.polygon(&dark, hex(0x030406));
        }
    })
}

// ---------------------------------------------------------------------------
// Home
// ---------------------------------------------------------------------------

pub(crate) const HOME_SECS: f32 = 1.8;

/// Home's picture, a little larger than the tile, drifting aside and back.
pub(crate) fn home_picture(picture: Arc<RenderImage>, age: Age) -> AnyElement {
    let away = age.map_or(0.0, |age| (age / HOME_SECS * PI).sin());
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let shot = picture.size(0);
            let cover =
                crate::motion::cover_bounds(bounds, shot.width.0 as f32, shot.height.0 as f32);
            let whole = size(cover.size.width * 1.07, cover.size.height * 1.07);
            let corner = cover.center() - point(whole.width / 2.0, whole.height / 2.0);
            let drift = point(px(-18.0 * away), px(-5.0 * away));
            // A picture that cannot be drawn leaves the dark tile.
            let _ = window.paint_image(
                bounds,
                Bounds::new(corner + drift, whole),
                Corners::all(px(TILE_RADIUS)),
                picture.clone(),
                0,
                false,
            );
        },
    )
    .absolute()
    .inset_0()
    .size_full()
    .into_any_element()
}

// ---------------------------------------------------------------------------
// Video
// ---------------------------------------------------------------------------

pub(crate) const VIDEO_SECS: f32 = 0.8;

/// Which of `count` shapes shows the film: one after another, back to the `picked` one.
fn shape_at(picked: usize, count: usize, age: Age) -> usize {
    age.map_or(picked, |age| {
        (picked + 1 + (age / VIDEO_SECS * count as f32) as usize) % count
    })
}

/// A small sailboat on the water, in the film's box.
fn boat(pen: &mut Pen, (x, w, h): (f32, f32, f32), ink: Hsla) {
    let middle = x + w * if w > h * 1.3 { 0.44 } else { 0.5 };
    let (u, sea) = (w.min(h), h * 0.74);
    let sun = u * 0.24;
    let water = Bounds::new(pen.at(x, sea), size(px(w), px(h - sea)));
    pen.window
        .paint_quad(gpui::fill(water, ink.opacity(0.27)).corner_radii(Corners {
            bottom_left: px(6.0),
            bottom_right: px(6.0),
            ..Corners::default()
        }));
    let sky = (x + w * 0.90 - sun, h * 0.13, sun, sun);
    pen.block(sky, sun, ink.opacity(0.35));
    let foot = sea - u * 0.07;
    let mast = middle - u * 0.02;
    pen.polygon(
        &[(mast, h * 0.18), (mast, foot), (middle - u * 0.27, foot)],
        ink,
    );
    let jib = middle + u * 0.03;
    pen.polygon(
        &[(jib, h * 0.28), (jib, foot), (middle + u * 0.21, foot)],
        ink.opacity(0.67),
    );
    pen.polygon(
        &[
            (middle - u * 0.30, sea - u * 0.03),
            (middle + u * 0.28, sea - u * 0.03),
            (middle + u * 0.17, sea + u * 0.10),
            (middle - u * 0.19, sea + u * 0.10),
        ],
        ink,
    );
}

/// The shapes a film can have, `side` high, with a film in the `picked` one.
pub(crate) fn film_shapes(
    ratios: Vec<f32>,
    side: f32,
    picked: Option<usize>,
    c: Inks,
    age: Age,
) -> AnyElement {
    let on = picked.map(|picked| shape_at(picked, ratios.len(), age));
    drawing(side, move |pen| {
        let mut x = 0.0;
        for (i, ratio) in ratios.into_iter().enumerate() {
            let w = ratio * side;
            pen.block((x, 0.0, w, side), 6.0, c.of(on == Some(i)));
            if on == Some(i) {
                boat(pen, (x, w, side), c.on_pale);
            }
            x += w + 8.0;
        }
    })
}

// ---------------------------------------------------------------------------
// Stops
// ---------------------------------------------------------------------------

/// How long the playhead takes to the next closed gate, and until it goes on from there.
const RUN_SECS: f32 = 0.35;
const STOP_SECS: f32 = 0.65;

pub(crate) fn stops_secs(on: [bool; 4]) -> f32 {
    on.iter().filter(|on| **on).count() as f32 * STOP_SECS + 0.9
}

/// The playhead's place, how much of it shows, and how far each gate is lifted. `gates` are
/// where the playhead halts; `end` is where the film ends.
fn stops_at(on: [bool; 4], gates: [f32; 4], end: f32, age: Age) -> (f32, f32, [f32; 4]) {
    let closed: Vec<usize> = (0..4).filter(|i| on[*i]).collect();
    let rest = closed.first().map_or(4.0, |i| gates[*i]);
    let mut lifted = [0.0; 4];
    let Some(age) = age else {
        return (rest, 1.0, lifted);
    };
    let out = closed.len() as f32 * STOP_SECS;
    let mut head = 4.0;
    for (n, &i) in closed.iter().enumerate() {
        let start = n as f32 * STOP_SECS;
        if age >= start {
            head = lerp(head, gates[i], ease((age - start) / RUN_SECS));
        }
        lifted[i] = ease((age - start - 0.45) / 0.18) * (1.0 - ease((age - out - 0.6) / 0.3));
    }
    if age >= out {
        head = lerp(head, end, ease((age - out) / 0.55));
    }
    if age >= out + 0.6 {
        return (rest, ease((age - out - 0.7) / 0.2), lifted);
    }
    (head, 1.0, lifted)
}

/// A strip of film with a gate at each point where kino can stop; the closed ones stand on it.
pub(crate) fn film_gates(on: [bool; 4], h: f32, c: Inks, ink: Hsla, age: Age) -> AnyElement {
    drawing(h, move |pen| {
        let w = pen.w;
        // Drawn for a height of 97.
        let k = (h / 97.0).min(1.0);
        let (top, film) = (30.0 * k, 44.0 * k);
        let mut strip = PathBuilder::fill();
        let outline = rounded_corners(w, film, 4.0);
        let outline: Vec<_> = outline.iter().map(|(x, y)| pen.at(*x, top + y)).collect();
        strip.add_polygon(&outline, true);
        let mut hole = |x: f32, y: f32, w: f32, h: f32| {
            let corners = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)];
            strip.add_polygon(&corners.map(|(x, y)| pen.at(x, y)), true);
        };
        for i in 0..((w - 3.0) / 11.0) as usize {
            for y in [top + 4.0 * k, top + film - 9.0 * k] {
                hole(4.0 + i as f32 * 11.0, y, 5.5, 5.0 * k);
            }
        }
        pen.shape(strip, c.clear);
        let gates = [0.0, 1.0, 2.0, 3.0].map(|i| (i + 0.86) * w / 4.0);
        for x in gates {
            // Up to the next gate, and inside the strip at its start.
            let left = (x - w / 4.0 + 8.0).max(4.0);
            let shot = (left, top + 13.0 * k, x - 8.0 - left, 18.0 * k);
            pen.block(shot, 2.0, c.clear);
        }
        let (head, shows, lifted) = stops_at(on, gates.map(|x| x - 11.0), w - 4.0, age);
        for (i, x) in gates.into_iter().enumerate() {
            if on[i] {
                let gate = (x - 5.0, 8.0 * k, 10.0, (88.0 - 65.0 * lifted[i]) * k);
                pen.block(gate, 4.0, c.shine);
            } else {
                pen.block((x - 3.0, 8.0 * k, 6.0, 14.0 * k), 3.0, c.clear);
            }
        }
        let head = (head - 1.5, 18.0 * k, 3.0, 68.0 * k);
        pen.block(head, 1.5, ink.opacity(shows));
    })
}

// ---------------------------------------------------------------------------
// Alerts
// ---------------------------------------------------------------------------

pub(crate) const ALERT_SECS: f32 = 0.9;

/// How far to the right the notice is, and how much of it shows.
fn notice_at(age: Age) -> (f32, f32) {
    match age {
        None => (0.0, 1.0),
        Some(age) if age < 0.18 => (60.0 * ease(age / 0.18), 1.0 - ease(age / 0.18)),
        Some(age) => (
            110.0 * (1.0 - ease_out((age - 0.24) / 0.5)),
            ((age - 0.24) / 0.2).clamp(0.0, 1.0),
        ),
    }
}

/// The notice `card`, `w` wide, sliding off its tile and in again.
pub(crate) fn notice(card: Div, w: f32, age: Age) -> AnyElement {
    let (right, shows) = notice_at(age);
    // The room reaches the tile's right edge, where the notice is cut.
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .left_0()
        .right(px(1.0 - TILE_PAD))
        .overflow_hidden()
        .child(
            card.absolute()
                .top_0()
                .left(px(right))
                .w(px(w))
                .opacity(shows),
        )
        .into_any_element()
}

// ---------------------------------------------------------------------------
// Performance
// ---------------------------------------------------------------------------

pub(crate) const BARS_SECS: f32 = 1.4;

/// How high bar `i` is, from its own `rest`, and whether it is lit.
fn bar_at(i: usize, rest: f32, lit: bool, age: Age) -> (f32, bool) {
    let Some(age) = age else {
        return (rest, lit);
    };
    let late = age - i as f32 * 0.04;
    let (up, down) = (ease(late / 0.22), ease((late - 0.62) / 0.5));
    let peak = 0.86 + 0.14 * (age * 34.0 + i as f32 * 1.9).sin();
    (
        rest + (peak - rest) * up * (1.0 - down),
        lit || (up > 0.5 && down < 0.5),
    )
}

/// The bars that show how hard kino works; the first `on` are lit.
pub(crate) fn bars(on: usize, bar_w: f32, h: f32, c: Inks, age: Age) -> AnyElement {
    const HEIGHTS: [f32; 7] = [0.45, 0.83, 0.62, 1.0, 0.71, 0.36, 0.55];
    drawing(h, move |pen| {
        for (i, rest) in HEIGHTS.into_iter().enumerate() {
            let (share, lit) = bar_at(i, rest, i < on, age);
            let x = i as f32 * (bar_w + 6.0);
            let bar = (x, h * (1.0 - share), bar_w, h * share);
            pen.block(bar, 6.0, c.of(lit));
        }
    })
}

// ---------------------------------------------------------------------------
// Storage
// ---------------------------------------------------------------------------

pub(crate) const REELS_SECS: f32 = 1.1;

/// The sizes of the reels for what is stored: a reel twice as big in area holds twice as much.
/// Nothing stored is no reel, and anything stored is one that can be seen.
fn reel_sizes(stored: [u64; 3], w: f32, h: f32) -> [f32; 3] {
    let most = stored.into_iter().max().unwrap_or(0).max(1) as f32;
    let share = stored.map(|bytes| match bytes {
        0 => 0.0,
        _ => (bytes as f32 / most).sqrt().max(0.2),
    });
    let across = 2.0 * share.iter().sum::<f32>().max(1.0);
    let biggest = (h / 2.0).min((w - 20.0) / across);
    share.map(|share| share * biggest)
}

fn add_circle(path: &mut PathBuilder, middle: Point<Pixels>, r: f32) {
    let radii = point(px(r), px(r));
    let (left, right) = (
        middle - point(px(r), px(0.0)),
        middle + point(px(r), px(0.0)),
    );
    path.move_to(left);
    path.arc_to(radii, px(0.0), false, true, right);
    path.arc_to(radii, px(0.0), false, true, left);
    path.close();
}

/// Film reels for renders, previews and the room left.
pub(crate) fn reels(stored: [u64; 3], h: f32, c: Inks, age: Age) -> AnyElement {
    drawing(h, move |pen| {
        let sizes = reel_sizes(stored, pen.w, h);
        let tile = Bounds::new(
            pen.at(1.0 - TILE_PAD, 0.0),
            size(px(pen.w + 2.0 * TILE_PAD - 2.0), px(h)),
        );
        let mut x = 0.0;
        let mut placed = Vec::new();
        for (i, r) in sizes.into_iter().enumerate().filter(|(_, r)| *r > 0.0) {
            placed.push((i, r, x + r));
            x += 2.0 * r + 10.0;
        }
        let from = pen.from;
        pen.window
            .with_content_mask(Some(gpui::ContentMask { bounds: tile }), |window| {
                for (i, r, middle) in placed {
                    // The full reels roll in from the left, the farther one first.
                    let back = age.filter(|_| i < 2).map_or(0.0, |age| {
                        let late = age - 0.04 - (1 - i) as f32 * 0.22;
                        (1.0 - ease_out(late / 0.8)) * (middle + r + 30.0)
                    });
                    let at = from + point(px(middle - back), px(h - r));
                    let mut reel = PathBuilder::fill();
                    add_circle(&mut reel, at, r);
                    if i < 2 {
                        add_circle(&mut reel, at, r * 0.10);
                        for hole in 0..5 {
                            let angle = hole as f32 * TAU / 5.0 - PI / 2.0 - back / r;
                            let away = point(px(angle.cos()), px(angle.sin())) * (r * 0.55);
                            add_circle(&mut reel, at + away, r * 0.21);
                        }
                    }
                    let fill = [c.shine, c.steel.into(), c.clear.into()][i];
                    if let Ok(path) = reel.build() {
                        window.paint_path(path, fill);
                    }
                }
            });
    })
}

// ---------------------------------------------------------------------------
// App icon
// ---------------------------------------------------------------------------

pub(crate) const ICONS_SECS: f32 = 1.9;

/// The icon in use, with three others behind it that fan out and go back.
pub(crate) fn icon_fan(
    icon: AppIcon,
    side: f32,
    w: f32,
    theme: &KinoTheme,
    age: Age,
) -> AnyElement {
    let open = age.map_or(0.0, |age| ease(age / 0.4) * (1.0 - ease((age - 1.5) / 0.4)));
    let step = lerp(15.0, ((w - side) / 3.0).clamp(15.0, side * 0.7), open);
    let dim = if theme.mode.is_dark() {
        hex(0x0a0d11)
    } else {
        hex(0xe1e7ee)
    };
    let first = AppIcon::ALL.iter().position(|one| *one == icon);
    let behind = (1..=3).rev().map(|i| {
        let other = AppIcon::ALL[(first.unwrap_or(0) + i) % AppIcon::ALL.len()];
        let near = i as f32 - 1.0;
        let z = side * (0.86 - 0.10 * near * (1.0 - open * 0.6));
        let light = (0.34 + 0.16 * (2.0 - near) / 2.0 + open * 0.45).min(1.0);
        crate::app_icons::picture(other, z)
            .absolute()
            .left(px(i as f32 * step + side - z))
            .top(px((side - z) / 2.0))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(z * 0.225))
                    .bg(dim.opacity(1.0 - light)),
            )
    });
    div()
        .relative()
        .size(px(side))
        .children(behind)
        .child(crate::app_icons::picture(icon, side))
        .into_any_element()
}

// ---------------------------------------------------------------------------
// Updates
// ---------------------------------------------------------------------------

pub(crate) const DIGITS_SECS: f32 = 1.1;

/// How far above its digit counter `i` still is, in digits.
fn digit_ahead(i: usize, age: Age) -> f32 {
    age.map_or(0.0, |age| {
        (1.0 - ease_out((age - 0.12 * i as f32) / 0.85)) * 10.0
    })
}

/// The version, its digits rolling into place like a counter.
pub(crate) fn rolling_version(version: &str, line_h: f32, age: Age) -> Div {
    let letters = version.chars().enumerate().map(|(i, letter)| {
        let ahead = digit_ahead(i, age);
        let Some(digit) = letter.to_digit(10).filter(|_| ahead > 0.0) else {
            return div().child(letter.to_string());
        };
        let shown = digit as f32 + ahead;
        let (low, part) = (shown.floor(), shown.fract());
        let rolling = [(low, part), (low + 1.0, part - 1.0)].map(|(value, below)| {
            div()
                .absolute()
                .left_0()
                .top(px(below * line_h))
                .child((value as u32 % 10).to_string())
        });
        div()
            .relative()
            .h(px(line_h))
            .overflow_hidden()
            // The digit it ends on keeps the place as wide as it will be.
            .child(div().opacity(0.0).child(letter.to_string()))
            .children(rolling)
    });
    div().flex().children(letters)
}

// ---------------------------------------------------------------------------
// Shortcuts
// ---------------------------------------------------------------------------

pub(crate) const KEYS_SECS: f32 = 1.3;

/// How far down key `i` is, 0 to 1: they are pressed one after another.
fn pressed(i: usize, age: Age) -> f32 {
    age.map_or(0.0, |age| {
        ease(1.0 - ((age - 0.12 - i as f32 * 0.17) / 0.12).abs())
    })
}

/// Six keys in two rows, `fit` of their full width; those marked `true` are brighter.
pub(crate) fn keys(fit: f32, c: Inks, ink: Hsla, age: Age) -> AnyElement {
    const ROWS: [[(&str, f32, bool); 3]; 2] = [
        [
            ("Space", 118.0, true),
            ("\u{2318}K", 56.0, true),
            ("R", 48.0, false),
        ],
        [("U", 48.0, false), ("F", 48.0, false), ("Esc", 62.0, false)],
    ];
    let rows = ROWS.into_iter().enumerate().map(|(row, keys)| {
        let caps = keys.into_iter().enumerate().map(|(i, (label, w, bright))| {
            let down = pressed(row * 3 + i, age);
            let plate = || div().absolute().inset_0().rounded(px(8.0));
            let cap = div()
                .absolute()
                .inset_0()
                .top(px(3.0 * down))
                .bottom(px(-3.0 * down))
                .flex()
                .items_center()
                .justify_center()
                .child(plate().bg(if bright { c.mid } else { c.clear }))
                .child(plate().bg(c.pale.opacity(0.59 * down)))
                .child(div().relative().child(label));
            div()
                .relative()
                .w(px(w * fit))
                .h(px(38.0))
                .flex_shrink_0()
                .text_color(ink)
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                // What the key goes down into.
                .child(plate().top(px(3.0)).bottom(px(-3.0)).bg(c.clear))
                .child(cap)
        });
        div().flex().gap(px(8.0)).children(caps)
    });
    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .children(rows)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_play_runs_once_for_each_time_the_pointer_comes_in() {
        let start = Instant::now();
        let at = |secs: f32| start + Duration::from_secs_f32(secs);
        let mut play = Play::default();
        assert_eq!(play.step(false, 1.0, at(0.0)), None);
        assert_eq!(play.step(true, 1.0, at(1.0)), Some(0.0));
        // Leaving and coming back in the middle does not start it over.
        assert!(play.step(false, 1.0, at(1.25)).is_some());
        assert!(play.step(true, 1.0, at(1.5)).is_some_and(|age| age > 0.4));
        // The pointer stays: it does not play again.
        assert_eq!(play.step(true, 1.0, at(2.5)), None);
        assert_eq!(play.step(true, 1.0, at(9.0)), None);
        assert_eq!(play.step(false, 1.0, at(9.5)), None);
        assert_eq!(play.step(true, 1.0, at(10.0)), Some(0.0));
    }

    /// Every play ends as the tile looks at rest, so nothing jumps when it stops.
    #[test]
    fn every_play_ends_where_it_rests() {
        let near = |a: f32, b: f32| assert!((a - b).abs() < 0.02, "{a} is not {b}");
        near(cut_at(0.5, Some(THEME_SECS)), 0.5);
        assert_eq!(shape_at(2, 4, Some(VIDEO_SECS - 0.01)), 2);
        let gates = [40.0, 100.0, 160.0, 220.0];
        for on in [[false; 4], [true, true, false, false], [true; 4]] {
            let end = stops_at(on, gates, 240.0, Some(stops_secs(on)));
            assert_eq!(end, stops_at(on, gates, 240.0, None));
        }
        near(notice_at(Some(ALERT_SECS)).0, 0.0);
        near(notice_at(Some(ALERT_SECS)).1, 1.0);
        for i in 0..7 {
            near(bar_at(i, 0.5, false, Some(BARS_SECS)).0, 0.5);
        }
        for i in 0..2 {
            near(digit_ahead(i, Some(DIGITS_SECS)), 0.0);
        }
        for i in 0..6 {
            near(pressed(i, Some(KEYS_SECS)), 0.0);
        }
    }

    #[test]
    fn the_playhead_halts_at_every_closed_gate_and_the_gate_lifts() {
        let gates = [40.0, 100.0, 160.0, 220.0];
        let on = [true, false, true, false];
        let (head, _, lifted) = stops_at(on, gates, 240.0, Some(0.64));
        assert_eq!((head, lifted), (40.0, [1.0, 0.0, 0.0, 0.0]));
        assert_eq!(stops_at(on, gates, 240.0, Some(STOP_SECS + 0.4)).0, 160.0);
    }

    #[test]
    fn reels_fit_their_tile_and_show_what_is_stored() {
        let sizes = reel_sizes([18, 6, 16], 248.0, 94.0);
        assert!(sizes[0] > sizes[2] && sizes[2] > sizes[1]);
        assert!(2.0 * sizes.iter().sum::<f32>() + 20.0 <= 248.1);
        assert_eq!(reel_sizes([0, 0, 5], 248.0, 94.0)[0], 0.0);
        assert!(reel_sizes([1_000_000, 1, 0], 248.0, 94.0)[1] > 5.0);
    }
}
