//! How it looks while kino films a page or an app: the page in the film's place with kino's pointer on
//! it, and under it what kino does, the buttons that steer it and one strip per clip. What it
//! shows comes from `shell_shoot.rs`.

use std::sync::Arc;

use gpui::{
    Bounds, BoxShadow, Corners, Div, FontWeight, Hsla, PathBuilder, Pixels, Point, RenderImage,
    Role, SharedString, Stateful, canvas, div, linear_color_stop, linear_gradient, point,
    prelude::*, px, size,
};
use kino_agent::shoot_screen::{ShootButton, ShootNow, ShootScreen, ShootWish};

use crate::cinema::{self, ButtonSize};
use crate::motion::{presence, presence_w, text_swap};
use crate::recorder_popover::format_clock;
use crate::stage::{FILM_CORNER, FILM_SIDE, StageEvent, StageEventHandler};
use crate::theme::{KinoTheme, hexa};
use crate::ui_rules::{ControlRole, claim_control};

const ROW_H: f32 = 64.0;
const STRIP_H: f32 = 104.0;
const STRIP_GAP: f32 = 6.0;
/// How far the line of the running clip stands out over and under its strip.
const LINE_OUT: f32 = 8.0;
const RING: f32 = 19.0;
/// The length a clip is drawn with until it is filmed, in seconds.
const PLANNED_SECS: f64 = 6.0;

/// The page on the stage.
pub struct PagePart {
    /// Left, top, width and height on the stage.
    pub place: (f32, f32, f32, f32),
    /// Its size in its own points, without an app's title bar.
    pub page: (f64, f64),
    pub picture: Option<Arc<RenderImage>>,
    pub leaving: Option<(Arc<RenderImage>, f32)>,
    pub pointer: Option<Pointer>,
    pub signs_in: bool,
    pub shadow: Vec<BoxShadow>,
}

/// kino's pointer, in points of the page.
pub struct Pointer {
    pub at: (f64, f64),
    pub to: (f64, f64),
    /// It goes to something it will click or type into.
    pub aims: bool,
}

/// One clip of the shoot.
pub struct Strip {
    pub name: String,
    pub seconds: Option<f64>,
    pub picture: Option<Arc<RenderImage>>,
    /// How much of it is done, while it is filmed.
    pub runs: Option<f32>,
}

pub struct UnderPart {
    pub screen: ShootScreen,
    pub strips: Vec<Strip>,
    /// The panel asks the person something.
    pub asks: bool,
    /// The person holds the whole video, and the camera with it.
    pub held: bool,
    /// There is a clip that can be filmed again.
    pub again: bool,
}

fn blank(theme: &KinoTheme) -> Hsla {
    hexa(if theme.mode.is_dark() {
        0x0e151cff
    } else {
        0xffffff8c
    })
}

pub fn page(part: PagePart, theme: &KinoTheme, shown: f32, on_event: &StageEventHandler) -> Div {
    let (x, y, w, h) = part.place;
    let whole = |image| {
        crate::timeline_paint::cover_picture(image, FILM_CORNER)
            .absolute()
            .inset_0()
    };
    let (theme, done) = (*theme, on_event.clone());
    div()
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(w))
        .h(px(h))
        .rounded(px(FILM_CORNER))
        .opacity(shown)
        .shadow(part.shadow)
        .bg(blank(&theme))
        .children(part.picture.map(whole))
        .children(part.leaving.map(|(old, left)| whole(old).opacity(left)))
        .children(part.pointer.map(|hand| {
            let scale = w / part.page.0.max(1.0) as f32;
            pointer(hand, scale)
        }))
        .child(presence("shoot-sign-in", part.signs_in, move |t| {
            sign_in(&theme, w, t, done)
        }))
}

/// The page is in kino's own browser window now, where the person signs in.
fn sign_in(theme: &KinoTheme, w: f32, t: f32, on_event: StageEventHandler) -> Div {
    div()
        .absolute()
        .inset_0()
        .rounded(px(FILM_CORNER))
        .bg(blank(theme))
        .opacity(t)
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(14.0))
        .px(px(24.0))
        .text_center()
        .text_color(cinema::ink(theme))
        .child(
            div()
                .text_size(px((w * 0.05).clamp(24.0, 42.0)))
                .font_weight(FontWeight::SEMIBOLD)
                .child(crate::reach::says("Sign in, then press Done")),
        )
        .child(div().text_size(px(17.0)).child(crate::reach::says(
            "Nothing is filmed, and kino can't see the page.",
        )))
        .child(
            div().mt(px(14.0)).child(
                cinema::button("shoot-signed-in", "Done", theme)
                    .size(ButtonSize::Large)
                    .width(132.0)
                    .lit(0.9)
                    .spoken("Done, I am signed in")
                    .on_click(move |_, _, _| {
                        on_event(StageEvent::SteerShoot(ShootButton::SignedIn));
                    }),
            ),
        )
}

/// The arrow with its tip at the origin.
const ARROW: [(f32, f32); 7] = [
    (0.0, 0.0),
    (0.0, 22.0),
    (5.2, 17.4),
    (8.8, 25.2),
    (12.4, 23.6),
    (8.9, 15.9),
    (15.8, 15.6),
];

fn pointer(hand: Pointer, scale: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let on_page = |(x, y): (f64, f64)| {
                bounds.origin + point(px(x as f32 * scale), px(y as f32 * scale))
            };
            let (at, to) = (on_page(hand.at), on_page(hand.to));
            let white = gpui::white();
            if hand.aims {
                if let Some((from, bend, end)) = way_to_ring(at, to) {
                    let mut line = PathBuilder::stroke(px(2.0));
                    line.move_to(from);
                    line.curve_to(end, bend);
                    if let Ok(path) = line.build() {
                        window.paint_path(path, white.opacity(0.75));
                    }
                }
                let ring = Bounds::new(
                    to - point(px(RING), px(RING)),
                    size(px(RING * 2.0), px(RING * 2.0)),
                );
                window.paint_quad(gpui::quad(
                    ring,
                    px(RING),
                    white.opacity(0.12),
                    px(2.0),
                    white,
                    gpui::BorderStyle::Solid,
                ));
            }
            for (mut shape, color) in [
                (PathBuilder::stroke(px(3.0)), gpui::black().opacity(0.85)),
                (PathBuilder::fill(), white),
            ] {
                for (index, (x, y)) in ARROW.into_iter().enumerate() {
                    let corner = at + point(px(x), px(y));
                    if index == 0 {
                        shape.move_to(corner);
                    } else {
                        shape.line_to(corner);
                    }
                }
                shape.close();
                if let Ok(path) = shape.build() {
                    window.paint_path(path, color);
                }
            }
        },
    )
    .absolute()
    .inset_0()
}

/// A bowed line from the pointer to the edge of the ring around `to`: its start, its bend and its
/// end. `None` once the pointer is there.
fn way_to_ring(
    at: Point<Pixels>,
    to: Point<Pixels>,
) -> Option<(Point<Pixels>, Point<Pixels>, Point<Pixels>)> {
    let (dx, dy) = (f32::from(to.x - at.x), f32::from(to.y - at.y));
    let far = dx.hypot(dy);
    if far <= RING + 4.0 {
        return None;
    }
    // Beside the middle of the way, by a fifth of its length.
    let bend = (dx * 0.5 - dy * 0.2, dy * 0.5 + dx * 0.2);
    let (bx, by) = (dx - bend.0, dy - bend.1);
    let left = 1.0 - RING / bx.hypot(by).max(RING);
    let end = (bend.0 + bx * left, bend.1 + by * left);
    let place = |(x, y): (f32, f32)| at + point(px(x), px(y));
    Some((at, place(bend), place(end)))
}

/// What the row under the page says first.
fn head(part: &UnderPart) -> &'static str {
    let screen = &part.screen;
    if screen.wish == Some(ShootWish::Stop) {
        return "Stopping";
    }
    if screen.now == ShootNow::SigningIn || part.asks {
        return "Waiting for you";
    }
    match (screen.now, screen.wish) {
        (ShootNow::Filming, Some(ShootWish::Pause)) if !screen.held => "Pausing",
        (_, Some(ShootWish::Pause)) => "Paused",
        _ if part.held => "Paused",
        (ShootNow::Filming, _) => "Filming",
        _ => "Getting ready",
    }
}

/// What a screen reader says when the shoot goes on to something else.
pub fn spoken(screen: &ShootScreen) -> String {
    match (screen.now, &screen.clip) {
        (ShootNow::SigningIn, _) => {
            "Sign in in kino's browser window, then press Done. Nothing is filmed.".into()
        }
        (ShootNow::Filming, Some(clip)) => format!("Filming {clip}."),
        _ => format!("Getting ready to film {}.", place(screen)),
    }
}

/// What is filmed, as people say it: the app's name, or the site without `https://` and the page's
/// own path.
pub fn place(screen: &ShootScreen) -> String {
    if let Some(name) = &screen.app {
        return name.clone();
    }
    let url = screen.url.as_str();
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    rest[..end].trim_start_matches("www.").to_string()
}

/// The left edge and the width of every strip in a row `w` wide.
fn strip_places(seconds: &[Option<f64>], w: f32) -> Vec<(f32, f32)> {
    // A very short or long clip still leaves room for the names of the others.
    let share = |secs: &Option<f64>| secs.unwrap_or(PLANNED_SECS).clamp(3.0, 15.0) as f32;
    let all: f32 = seconds.iter().map(share).sum();
    let room = (w - STRIP_GAP * seconds.len().saturating_sub(1) as f32).max(0.0);
    let mut x = 0.0;
    (seconds.iter())
        .map(|secs| {
            let place = (x, room * share(secs) / all);
            x += place.1 + STRIP_GAP;
            place
        })
        .collect()
}

pub fn under(
    part: &UnderPart,
    theme: &KinoTheme,
    (w, h): (f32, f32),
    shown: f32,
    on_event: &StageEventHandler,
) -> Div {
    let strip_h = (h - ROW_H - LINE_OUT - 14.0).min(STRIP_H);
    let inside = w - 2.0 * FILM_SIDE;
    let seconds: Vec<_> = part.strips.iter().map(|strip| strip.seconds).collect();
    let places = strip_places(&seconds, inside);
    let strips = (part.strips.iter().zip(places))
        .map(|(one, (x, w))| strip(one, theme, (w, strip_h)).left(px(x)));
    div()
        .absolute()
        .left_0()
        .bottom_0()
        .w(px(w))
        .h(px(h))
        .px(px(FILM_SIDE))
        .opacity(shown)
        .occlude()
        .text_color(cinema::ink(theme))
        .child(row(part, theme, inside, on_event))
        .when(strip_h >= 44.0, |el| {
            el.child(
                div()
                    .relative()
                    .w(px(inside))
                    .h(px(strip_h))
                    .children(strips),
            )
        })
}

fn row(part: &UnderPart, theme: &KinoTheme, w: f32, on_event: &StageEventHandler) -> Div {
    claim_control(ControlRole::SteerFilming, "stage_shoot");
    let screen = &part.screen;
    let stops = screen.wish == Some(ShootWish::Stop);
    let steers = screen.now != ShootNow::SigningIn && !part.asks && !stops;
    let paused = screen.wish == Some(ShootWish::Pause) || part.held;
    let filming = screen.now == ShootNow::Filming;
    // Beside a narrow page there is no room for whole words.
    let short = w < 460.0;
    let doing = if steers && !short {
        screen.doing.clone()
    } else {
        String::new()
    };
    let again = screen.wish == Some(ShootWish::Again);
    let button = {
        let (theme, on_event) = (*theme, on_event.clone());
        move |id: &'static str, label: &'static str, press: ShootButton, off: bool| {
            let on_event = on_event.clone();
            cinema::button(id, label, &theme)
                .size(ButtonSize::Medium)
                .disabled(off)
                .on_click(move |_, _, _| on_event(StageEvent::SteerShoot(press)))
        }
    };
    let (pause, retake, stop) = (button.clone(), button.clone(), button);
    div()
        .h(px(ROW_H))
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_size(px(20.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(text_swap("shoot-head", head(part)).spoken())
                .when(filming && !stops, |el| {
                    el.child(div().min_w(px(40.0)).child(format_clock(screen.seconds)))
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .ml(px(10.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(15.0))
                .font_weight(FontWeight::MEDIUM)
                .child(text_swap("shoot-doing", doing)),
        )
        .child(presence_w("shoot-pause", steers, move |t| {
            let (label, press) = if paused {
                ("Go on", ShootButton::GoOn)
            } else {
                ("Pause", ShootButton::Pause)
            };
            div()
                .debug_selector(|| "shoot-pause".into())
                .opacity(t)
                .child(pause("shoot-pause-button", label, press, false).width(84.0))
        }))
        .child(presence_w(
            "shoot-again",
            steers && (filming || part.again),
            move |t| {
                div().opacity(t).child(
                    retake(
                        "shoot-again-button",
                        if short { "Again" } else { "Film it again" },
                        ShootButton::Again,
                        again,
                    )
                    .spoken("Film it again"),
                )
            },
        ))
        .child(
            stop(
                "shoot-stop-button",
                if short { "Stop" } else { "Stop filming" },
                ShootButton::Stop,
                stops,
            )
            .spoken("Stop filming"),
        )
}

fn strip(part: &Strip, theme: &KinoTheme, (w, h): (f32, f32)) -> Stateful<Div> {
    let runs = part.runs;
    let over_picture = part.picture.is_some() || runs.is_some();
    let ink = if over_picture {
        gpui::white()
    } else {
        cinema::ink(theme)
    };
    let fills = runs.unwrap_or(1.0).clamp(0.0, 1.0) * w;
    let ground: Hsla = if over_picture {
        hexa(0x0e151cff)
    } else {
        blank(theme)
    };
    let shade = linear_gradient(
        180.0,
        linear_color_stop(gpui::black().opacity(0.0), 0.35),
        linear_color_stop(gpui::black().opacity(0.72), 1.0),
    );
    let spoken = match (part.seconds, runs) {
        (_, Some(_)) => format!("{}, filming now", part.name),
        (Some(secs), None) => format!("{}, filmed, {}", part.name, clip_clock(secs)),
        (None, None) => format!("{}, not filmed yet", part.name),
    };
    div()
        .id(SharedString::from(format!("strip {}", part.name)))
        .role(Role::Image)
        .aria_label(spoken)
        .absolute()
        .top_0()
        .w(px(w))
        .h(px(h))
        .rounded(px(FILM_CORNER))
        .bg(ground)
        .children(part.picture.clone().map(|picture| {
            div()
                .absolute()
                .left_0()
                .top_0()
                .w(px(fills))
                .h(px(h))
                .overflow_hidden()
                .child(
                    film_of(picture)
                        .absolute()
                        .left_0()
                        .top_0()
                        .w(px(w))
                        .h(px(h)),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .w(px(w))
                        .h(px(h))
                        .rounded(px(FILM_CORNER))
                        .bg(shade),
                )
        }))
        .child(
            div()
                .absolute()
                .left(px(12.0))
                .right(px(12.0))
                .bottom(px(9.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(px(15.0))
                .line_height(px(20.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ink)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(part.name.clone()),
                )
                // In a narrow strip the name needs the room.
                .children((part.seconds.filter(|_| runs.is_none() && w >= 150.0)).map(clip_clock)),
        )
        .children(runs.map(|_| {
            div()
                .absolute()
                .left(px((fills - 1.0).max(0.0)))
                .top(px(-LINE_OUT))
                .w(px(2.0))
                .h(px(h + 2.0 * LINE_OUT))
                .rounded(px(1.0))
                .bg(cinema::ink(theme))
                // Dark on the dark part of the strip, it would not be seen.
                .when(!theme.mode.is_dark(), |el| {
                    el.shadow(vec![
                        BoxShadow::new(px(0.0), px(0.0), gpui::white().opacity(0.9))
                            .spread_radius(px(1.0)),
                    ])
                })
        }))
}

fn clip_clock(secs: f64) -> String {
    format_clock(secs.max(0.0).round() as u64)
}

/// The picture side by side, as often as it fits.
fn film_of(image: Arc<RenderImage>) -> Div {
    div().child(
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let own = image.size(0);
                let aspect = own.width.0 as f32 / own.height.0.max(1) as f32;
                let step = (bounds.size.height * aspect).max(px(24.0));
                let mut left = px(0.0);
                while left < bounds.size.width {
                    let w = step.min(bounds.size.width - left);
                    let part = Bounds::new(
                        bounds.origin + point(left, px(0.0)),
                        size(w, bounds.size.height),
                    );
                    let (first, last) = (left == px(0.0), left + step >= bounds.size.width);
                    let round = |on: bool| px(if on { FILM_CORNER } else { 0.0 });
                    let corners = Corners {
                        top_left: round(first),
                        bottom_left: round(first),
                        top_right: round(last),
                        bottom_right: round(last),
                    };
                    let place = crate::timeline_paint::cover(part, &image);
                    let _ = window.paint_image(part, place, corners, image.clone(), 0, false);
                    left += step;
                }
            },
        )
        .size_full(),
    )
}

#[cfg(test)]
mod tests {
    use super::{RING, STRIP_GAP, place, spoken, strip_places, way_to_ring};
    use gpui::{point, px};

    #[test]
    fn a_site_goes_by_its_host_and_an_app_by_its_name() {
        let state = crate::fixtures::fixture("filming-ready").expect("the fixture");
        let mut screen = state.filming.clone().expect("a shoot");
        assert_eq!(place(&screen), "localhost:4321");
        screen.url = "app:test.harbor".into();
        screen.app = Some("Harbor".into());
        assert_eq!(spoken(&screen), "Getting ready to film Harbor.");
    }

    #[test]
    fn strips_fill_the_row_and_longer_clips_are_wider() {
        let places = strip_places(&[Some(4.0), Some(8.0), None], 900.0);
        assert!(places[1].1 > places[2].1 && places[2].1 > places[0].1);
        let (x, w) = places[2];
        assert!((x + w - 900.0).abs() < 0.1, "{places:?}");
        assert!((places[1].0 - places[0].1 - STRIP_GAP).abs() < 0.1);
    }

    #[test]
    fn the_line_ends_on_the_ring_and_goes_when_the_pointer_is_there() {
        let to = point(px(400.0), px(100.0));
        let (_, _, end) = way_to_ring(point(px(100.0), px(300.0)), to).expect("a line");
        let off = f32::from(end.x - to.x).hypot(f32::from(end.y - to.y));
        assert!((off - RING).abs() < 0.5, "{off}");
        assert!(way_to_ring(point(px(395.0), px(110.0)), to).is_none());
    }
}
