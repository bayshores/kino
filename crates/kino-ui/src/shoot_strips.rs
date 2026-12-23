//! One strip per clip, in the timeline's place while kino films. A filmed clip plays on the stage
//! when its strip is pressed.

use std::sync::Arc;

use gpui::{
    AnyElement, Bounds, BoxShadow, Corners, Div, FontWeight, Hsla, RenderImage, Role, SharedString,
    Stateful, canvas, div, linear_color_stop, linear_gradient, point, prelude::*, px, size,
};

use crate::cinema;
use crate::motion::{hover_tween, tween, tween_on};
use crate::reach::Reach;
use crate::recorder_popover::format_clock;
use crate::shoot_row::ROW_H;
use crate::stage::{FILM_CORNER, FILM_SIDE, FilmEvent, StageEvent, StageEventHandler};
use crate::theme::{KinoTheme, hexa};

const STRIP_H: f32 = 120.0;
const STRIP_GAP: f32 = 6.0;
/// The row and the strips take no more than this under the picture.
pub const UNDER_H: f32 = 200.0;
/// From the row of buttons to the strips.
const UNDER_ROW: f32 = 14.0;
/// How far the line of the running clip stands out over and under its strip.
const LINE_OUT: f32 = 8.0;
/// The length a clip is drawn with until it is filmed, in seconds.
const PLANNED_SECS: f64 = 6.0;

/// What there is of a clip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Film {
    Planned,
    /// It is filmed now: how much of it is done, and whether the camera runs.
    Runs {
        share: f32,
        records: bool,
    },
    Filmed,
    /// The film shows a place that is not wanted anymore.
    OldSite,
    /// The person wants it filmed again.
    Again,
}

/// One clip of the shoot.
pub struct Strip {
    pub name: String,
    pub film: Film,
    /// Its length once it is filmed.
    pub seconds: Option<f64>,
    /// A few moments of it, in order.
    pub pictures: Vec<Arc<RenderImage>>,
    /// A press plays it on the stage.
    pub plays: bool,
    /// It is on the stage now.
    pub watched: bool,
}

/// How high the strips are in a box `h` high, and the room between the row and the box's top.
fn heights(h: f32) -> (f32, f32) {
    let strips = (h - ROW_H - UNDER_ROW - FILM_SIDE - 6.0).min(STRIP_H);
    let top = (h - ROW_H - UNDER_ROW - FILM_SIDE - strips).clamp(6.0, 12.0);
    (strips, top)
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

/// The row and the strips, in a box `w` x `h` under the picture.
pub fn under(
    row: Div,
    strips: Vec<Strip>,
    theme: &KinoTheme,
    (w, h): (f32, f32),
    shown: f32,
    on_event: &StageEventHandler,
) -> Div {
    let (strip_h, top) = heights(h);
    let inside = w - 2.0 * FILM_SIDE;
    let seconds: Vec<_> = strips.iter().map(|strip| strip.seconds).collect();
    let places = strip_places(&seconds, inside);
    let strips = strips.into_iter().zip(places).map(|(one, (x, w))| {
        let glides = SharedString::from(format!("strip-place {}", one.name));
        let grows = SharedString::from(format!("strip-width {}", one.name));
        let (theme, on_event) = (*theme, on_event.clone());
        // A clip that gets its real length moves its neighbors softly, both edges at one pace.
        tween(glides, x, move |x| {
            tween(grows, w, move |w| {
                strip(one, &theme, (w, strip_h), &on_event).left(px(x))
            })
        })
    });
    div()
        .absolute()
        .left_0()
        .bottom_0()
        .w(px(w))
        .h(px(h))
        .px(px(FILM_SIDE))
        .pt(px(top))
        .opacity(shown)
        .occlude()
        .text_color(cinema::ink(theme))
        .child(row)
        .when(strip_h >= 44.0, |el| {
            el.child(
                div()
                    .relative()
                    .mt(px(UNDER_ROW))
                    .w(px(inside))
                    .h(px(strip_h))
                    .children(strips),
            )
        })
}

/// What a screen reader says of a strip.
fn spoken(part: &Strip) -> String {
    let name = &part.name;
    match (part.film, part.seconds) {
        (Film::Runs { .. }, _) => format!("{name}, filming now"),
        (Film::OldSite, _) => format!("{name}, filmed on the old site"),
        (_, Some(secs)) if part.plays => {
            let secs = secs.max(0.0).round() as u64;
            let unit = if secs == 1 { "second" } else { "seconds" };
            let verb = if part.watched { "Stop" } else { "Play" };
            format!("{verb} {name}, {secs} {unit}")
        }
        (Film::Again, _) => format!("{name}, to film again"),
        (_, Some(secs)) => format!("{name}, filmed, {}", clip_clock(secs)),
        (_, None) => format!("{name}, not filmed yet"),
    }
}

fn strip(
    part: Strip,
    theme: &KinoTheme,
    (w, h): (f32, f32),
    on_event: &StageEventHandler,
) -> Stateful<Div> {
    let share = match part.film {
        Film::Runs { share, .. } => Some(share.clamp(0.0, 1.0)),
        _ => None,
    };
    let fills = share.unwrap_or(1.0) * w;
    let gone = matches!(part.film, Film::OldSite | Film::Again) && !part.watched;
    let on_picture = !part.pictures.is_empty() || share.is_some();
    let said = spoken(&part);
    let el = div()
        .id("strip")
        .debug_selector(|| format!("strip {}", part.name))
        .absolute()
        .top_0()
        .w(px(w))
        .h(px(h))
        .rounded(px(FILM_CORNER))
        .bg(if on_picture {
            hexa(0x0e151cff)
        } else {
            planned_fill(theme)
        });
    let film = (!part.pictures.is_empty()).then(|| film(part.pictures.clone(), (w, h), fills));
    let el = el
        .children(film.map(|film| {
            tween_on("dimmed", gone, move |t| {
                div()
                    .absolute()
                    .inset_0()
                    .opacity(1.0 - 0.62 * t)
                    .child(film)
            })
        }))
        .child(words(&part, theme, on_picture, w))
        .children(match part.film {
            Film::Runs { records, .. } => Some(edge_line(records, fills, h, theme)),
            _ => None,
        });
    // The dark ring of the light theme needs some light between it and a dark film.
    let (ink, out) = (
        cinema::ink(theme),
        if theme.mode.is_dark() { 2.0 } else { 4.0 },
    );
    let el = el.child(tween_on("ring", part.watched, move |t| {
        div()
            .absolute()
            .inset(px(-out))
            .rounded(px(FILM_CORNER + out))
            .border_2()
            .border_color(ink)
            .opacity(t)
    }));
    if !part.plays {
        return el.role(Role::Image).aria_label(said);
    }
    let on_event = on_event.clone();
    el.child(hover_tween("light", |t| {
        div()
            .absolute()
            .inset_0()
            .rounded(px(FILM_CORNER))
            .bg(gpui::white().opacity(0.12 * t))
    }))
    .cursor_pointer()
    .control(Role::Button, said, theme)
    .on_click(move |_, _, _| {
        on_event(StageEvent::Film(FilmEvent::Watch(part.name.clone())));
    })
}

/// A clip that is not filmed yet.
fn planned_fill(theme: &KinoTheme) -> Hsla {
    hexa(if theme.mode.is_dark() {
        0x0e151cff
    } else {
        0xffffff8c
    })
}

/// The clip's name, and its length or why it does not count.
fn words(part: &Strip, theme: &KinoTheme, on_picture: bool, w: f32) -> Div {
    let strong = part.watched || matches!(part.film, Film::Runs { .. });
    let right = match (part.film, part.seconds) {
        (Film::OldSite, _) => Some("Old site".to_string()),
        (Film::Again, _) => Some("Again".to_string()),
        (Film::Filmed, Some(secs)) => Some(clip_clock(secs)),
        _ => None,
    };
    let name = div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .font_weight(crate::components::picked_weight(
            if strong { 1.0 } else { 0.0 },
            (FontWeight::MEDIUM, FontWeight::SEMIBOLD),
        ))
        .child(part.name.clone());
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
        .font_weight(FontWeight::MEDIUM)
        .text_color(if on_picture {
            gpui::white()
        } else {
            cinema::ink(theme)
        })
        .child(name)
        // In a narrow strip the name needs the room.
        .children(right.filter(|_| w >= 150.0))
}

/// Where the camera is in the running clip: red while it runs, else in the ink of the words.
fn edge_line(records: bool, x: f32, h: f32, theme: &KinoTheme) -> AnyElement {
    let (ink, dark) = (cinema::ink(theme), theme.mode.is_dark());
    tween_on("edge", records, move |t| {
        let line = move |color: Hsla, glow: Hsla, strength: f32| {
            div()
                .absolute()
                .inset_0()
                .rounded(px(1.0))
                .bg(color)
                .shadow(vec![
                    BoxShadow::new(px(0.0), px(0.0), glow).blur_radius(px(10.0)),
                ])
                .opacity(strength)
        };
        let red = hexa(0xff3a26ff);
        // Dark on the dark part of the strip, it would not be seen.
        let rim = gpui::white().opacity(if dark { 0.0 } else { 0.9 });
        div()
            .absolute()
            .left(px((x - 1.0).max(0.0)))
            .top(px(-LINE_OUT))
            .w(px(2.0))
            .h(px(h + 2.0 * LINE_OUT))
            .child(line(ink, rim, 1.0 - t))
            .child(line(red, red.opacity(0.7), t))
    })
    .into_any_element()
}

fn clip_clock(secs: f64) -> String {
    format_clock(secs.max(0.0).round() as u64)
}

/// The clip from its first moment to its last, dark at the bottom for the words, seen up to `fills`.
fn film(pictures: Vec<Arc<RenderImage>>, (w, h): (f32, f32), fills: f32) -> Div {
    let shade = linear_gradient(
        180.0,
        linear_color_stop(gpui::black().opacity(0.17), 0.35),
        linear_color_stop(gpui::black().opacity(0.77), 1.0),
    );
    let whole = || div().absolute().left_0().top_0().w(px(w)).h(px(h));
    div()
        .absolute()
        .left_0()
        .top_0()
        .w(px(fills))
        .h(px(h))
        .overflow_hidden()
        .child(whole().child(tiles(pictures)))
        .child(whole().rounded(px(FILM_CORNER)).bg(shade))
}

/// The pictures side by side in their own shape, as many as fit, spread over the whole clip.
fn tiles(pictures: Vec<Arc<RenderImage>>) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let Some(first) = pictures.first() else {
                return;
            };
            let own = first.size(0);
            let aspect = own.width.0 as f32 / own.height.0.max(1) as f32;
            let step = f32::from(bounds.size.height * aspect).max(24.0);
            let width = f32::from(bounds.size.width);
            let count = (width / step).ceil().max(1.0) as usize;
            for tile in 0..count {
                let left = tile as f32 * step;
                let w = step.min(width - left);
                let part = Bounds::new(
                    bounds.origin + point(px(left), px(0.0)),
                    size(px(w), bounds.size.height),
                );
                let round = |on: bool| px(if on { FILM_CORNER } else { 0.0 });
                let (starts, ends) = (round(tile == 0), round(tile + 1 == count));
                let corners = Corners {
                    top_left: starts,
                    bottom_left: starts,
                    top_right: ends,
                    bottom_right: ends,
                };
                let image = &pictures[tile * pictures.len() / count];
                let place = crate::timeline_paint::cover(part, image);
                let _ = window.paint_image(part, place, corners, image.clone(), 0, false);
            }
        },
    )
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_fill_the_row_and_longer_clips_are_wider() {
        let places = strip_places(&[Some(4.0), Some(8.0), None], 900.0);
        assert!(places[1].1 > places[2].1 && places[2].1 > places[0].1);
        let (x, w) = places[2];
        assert!((x + w - 900.0).abs() < 0.1, "{places:?}");
        assert!((places[1].0 - places[0].1 - STRIP_GAP).abs() < 0.1);
    }

    #[test]
    fn strips_are_120_high_and_get_lower_in_a_small_window() {
        assert_eq!(heights(200.0), (120.0, 12.0));
        let (strips, top) = heights(150.0);
        assert!(strips < 80.0 && top == 6.0);
    }

    #[test]
    fn a_screen_reader_hears_what_a_press_on_a_strip_does() {
        let mut one = Strip {
            name: "Home page".into(),
            film: Film::Filmed,
            seconds: Some(6.2),
            pictures: Vec::new(),
            plays: true,
            watched: false,
        };
        assert_eq!(spoken(&one), "Play Home page, 6 seconds");
        (one.plays, one.film) = (false, Film::OldSite);
        assert_eq!(spoken(&one), "Home page, filmed on the old site");
        (one.film, one.seconds) = (Film::Planned, None);
        assert_eq!(spoken(&one), "Home page, not filmed yet");
    }
}
