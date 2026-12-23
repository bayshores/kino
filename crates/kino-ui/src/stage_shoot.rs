//! The big picture of the filming screen: the page kino films with its pointer on it, a filmed clip,
//! or the place kino wants to film, in big letters. What it shows comes from `shell_shoot.rs`.

use std::sync::Arc;

use gpui::{
    AnyElement, Bounds, BoxShadow, Div, FontWeight, Hsla, PathBuilder, Pixels, Point, RenderImage,
    canvas, div, point, prelude::*, px, size,
};
use kino_agent::shoot_screen::ShootButton;

use crate::cinema::{self, ButtonSize};
use crate::motion::{presence, presence_keep};
use crate::stage::{FILM_CORNER, FilmEvent, StageEvent, StageEventHandler};
use crate::theme::{KinoTheme, hexa};

/// Red while the camera runs, in both themes.
pub const RECORDING: u32 = 0xd92c1cff;
const FRAME: f32 = 3.0;
const RING: f32 = 19.0;

/// The big picture.
pub struct PagePart {
    /// Left, top, width and height on the stage.
    pub place: (f32, f32, f32, f32),
    /// Its size in its own points, without an app's title bar.
    pub page: (f64, f64),
    pub picture: Option<Arc<RenderImage>>,
    pub leaving: Option<(Arc<RenderImage>, f32)>,
    pub pointer: Option<Pointer>,
    /// The camera runs, and this is what it films.
    pub records: bool,
    /// The person is about to leave this page.
    pub dims: bool,
    pub words: Option<StageWords>,
    pub shadow: Vec<BoxShadow>,
}

/// What stands on the stage while there is no picture.
#[derive(Clone, Debug, PartialEq)]
pub enum StageWords {
    Place {
        place: String,
        instead: Option<String>,
    },
    SignIn,
}

/// kino's pointer, in points of the page.
pub struct Pointer {
    pub at: (f64, f64),
    pub to: (f64, f64),
    /// It goes to something it will click or type into.
    pub aims: bool,
}

pub fn page(part: PagePart, theme: &KinoTheme, shown: f32, on_event: &StageEventHandler) -> Div {
    let (x, y, w, h) = part.place;
    let whole = |image| {
        crate::timeline_paint::cover_picture(image, FILM_CORNER)
            .absolute()
            .inset_0()
    };
    let (theme, on_event) = (*theme, on_event.clone());
    div()
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(w))
        .h(px(h))
        .rounded(px(FILM_CORNER))
        .opacity(shown)
        .shadow(part.shadow)
        .bg(empty(&theme))
        .children(part.picture.map(whole))
        .children(part.leaving.map(|(old, left)| whole(old).opacity(left)))
        .child(presence("shoot-dim", part.dims, |t| {
            div()
                .absolute()
                .inset_0()
                .rounded(px(FILM_CORNER))
                .bg(hexa(0x0a0e128c))
                .opacity(t)
        }))
        .children(part.pointer.map(|hand| {
            let scale = w / part.page.0.max(1.0) as f32;
            pointer(hand, scale)
        }))
        .child(presence_keep("shoot-words", part.words, move |words, t| {
            on_empty(&words, &theme, w, on_event)
                .bg(empty(&theme))
                .opacity(t)
        }))
        .child(presence("shoot-frame", part.records, |t| {
            div()
                .absolute()
                .inset(px(-FRAME))
                .rounded(px(FILM_CORNER + FRAME))
                .border_3()
                .border_color(hexa(RECORDING))
                .opacity(t)
        }))
}

/// The stage with nothing on it. No page shows through.
fn empty(theme: &KinoTheme) -> Hsla {
    hexa(if theme.mode.is_dark() {
        0x0a0e12ff
    } else {
        0xf3f6f8ff
    })
}

/// How big `words` are on a stage `w` wide, so that a long address still fits.
fn big_size(words: &str, w: f32) -> f32 {
    let fits = (w - 48.0) / (0.6 * words.chars().count().max(1) as f32);
    fits.min(w * 0.0524).clamp(18.0, 56.0)
}

fn on_empty(words: &StageWords, theme: &KinoTheme, w: f32, on_event: StageEventHandler) -> Div {
    let says = crate::reach::says;
    let big = |words: &str| {
        div()
            .max_w_full()
            .text_size(px(big_size(words, w)))
            .line_height(gpui::relative(1.2))
            .font_weight(FontWeight::SEMIBOLD)
            .whitespace_nowrap()
            .text_ellipsis()
            .child(says(words.to_string()))
    };
    let under = |words: String| {
        div()
            .mt(px(5.0))
            .text_size(px(18.0))
            .font_weight(FontWeight::MEDIUM)
            .child(says(words))
    };
    let lines: Vec<AnyElement> = match words {
        StageWords::Place { place, instead } => {
            let old = instead
                .as_ref()
                .map(|old| under(format!("Instead of {old}")));
            let old = old.map(IntoElement::into_any_element);
            std::iter::once(big(place).into_any_element())
                .chain(old)
                .collect()
        }
        StageWords::SignIn => vec![
            big("Sign in, then press Done").into_any_element(),
            under("Nothing is filmed, and kino can't see the page.".into()).into_any_element(),
            sign_in_buttons(theme, on_event).into_any_element(),
        ],
    };
    div()
        .absolute()
        .inset_0()
        .rounded(px(FILM_CORNER))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(12.0))
        .px(px(24.0))
        .text_center()
        .text_color(cinema::ink(theme))
        .children(lines)
}

/// The page is in kino's own browser window now, where the person signs in.
fn sign_in_buttons(theme: &KinoTheme, on_event: StageEventHandler) -> Div {
    let button = |id: &'static str, label: &'static str, event: FilmEvent| {
        let on_event = on_event.clone();
        cinema::button(id, label, theme)
            .size(ButtonSize::Large)
            .on_click(move |_, _, _| on_event(StageEvent::Film(event.clone())))
    };
    div()
        .mt(px(12.0))
        .flex()
        .gap(px(10.0))
        .child(
            button("shoot-sign-in-window", "Show window", FilmEvent::ShowSignIn)
                .width(130.0)
                .spoken("Show the window to sign in"),
        )
        .child(
            button(
                "shoot-signed-in",
                "Done",
                FilmEvent::Steer(ShootButton::SignedIn),
            )
            .width(120.0)
            .lit(0.9)
            .spoken("Done, I am signed in"),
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
    // Beside the middle of the way, by a third of its length.
    let bend = (dx * 0.5 - dy * 0.34, dy * 0.5 + dx * 0.34);
    let (bx, by) = (dx - bend.0, dy - bend.1);
    let left = 1.0 - RING / bx.hypot(by).max(RING);
    let end = (bend.0 + bx * left, bend.1 + by * left);
    let place = |(x, y): (f32, f32)| at + point(px(x), px(y));
    Some((at, place(bend), place(end)))
}

#[cfg(test)]
mod tests {
    use super::{RING, big_size, way_to_ring};
    use gpui::{point, px};

    #[test]
    fn a_long_address_gets_smaller_letters() {
        assert_eq!(big_size("localhost:4321", 860.0), 860.0 * 0.0524);
        let long = big_size("a-very-long-name-of-a-site.staging.example.com", 860.0);
        assert!((18.0..40.0).contains(&long), "{long}");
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
