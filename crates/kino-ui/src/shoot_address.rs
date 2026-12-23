//! The address kino films, beside the video's title, and the field to film another one.

use gpui::{Div, FontWeight, Role, Stateful, div, prelude::*, px, relative};

use crate::cinema::{self, ButtonSize};
use crate::input::render_editable_line;
use crate::motion::{MotionSpec, presence_keep};
use crate::stage::{FilmEvent, StageEvent, StageEventHandler};
use crate::theme::{KinoTheme, hexa};

const PILL_H: f32 = 38.0;
const FIELD_H: f32 = 44.0;
const FIELD_W: f32 = 460.0;
const FIELD_LEAST_W: f32 = 276.0;

/// What stands beside the title.
#[derive(Clone, Debug, PartialEq)]
pub enum Address {
    /// Only the name: an app has no address, and a page the person signs in to keeps its own.
    Fixed(String),
    Site(String),
    Typing {
        typed: String,
        focused: bool,
        sends: bool,
    },
}

/// The pill and the field share their left edge, so nothing beside them moves. With too little
/// room for the field it covers the title, never the chat.
pub fn address(
    part: Option<Address>,
    theme: &KinoTheme,
    on_event: &StageEventHandler,
) -> impl IntoElement + use<> {
    let (typing, still) = match part {
        Some(Address::Typing { .. }) => (part, None),
        still => (None, still),
    };
    let (theme, on_event) = (*theme, on_event.clone());
    let pill_event = on_event.clone();
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .h(px(PILL_H))
        .child(
            presence_keep("filmed-address", still, move |still, t| {
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .max_w_full()
                    .opacity(t)
                    .child(pill(&still, &theme, pill_event))
            })
            .durations(MotionSpec::REVEAL, MotionSpec::LEAVE),
        )
        .child(
            presence_keep("typed-address", typing, move |typing, t| {
                div()
                    .absolute()
                    .left_0()
                    .top(px((PILL_H - FIELD_H) / 2.0))
                    .w_full()
                    .h(px(FIELD_H))
                    .flex()
                    .justify_end()
                    .opacity(t)
                    .child(
                        div()
                            .flex_none()
                            .w(relative(0.7 + 0.3 * t))
                            .min_w(px(FIELD_LEAST_W))
                            .max_w(px(FIELD_W))
                            .h_full()
                            .mr_auto()
                            .debug_selector(|| "film-address-field".into())
                            .children(field(&typing, &theme, &on_event)),
                    )
            })
            .durations(MotionSpec::REVEAL, MotionSpec::LEAVE),
        )
}

fn pill(still: &Address, theme: &KinoTheme, on_event: StageEventHandler) -> Div {
    let place = |place: &str| {
        div()
            .min_w_0()
            .text_size(px(15.0))
            .font_weight(FontWeight::SEMIBOLD)
            .whitespace_nowrap()
            .text_ellipsis()
            .child(crate::reach::says(place.to_string()))
    };
    match still {
        Address::Site(site) => div().debug_selector(|| "film-change".into()).child(
            cinema::button("film-change", "Change", theme)
                .mark(place(site).pr(px(6.0)))
                .spoken(format!("{site}. Change the address"))
                .on_click(move |_, _, _| on_event(StageEvent::Film(FilmEvent::Change))),
        ),
        Address::Fixed(name) => div()
            .h(px(PILL_H))
            .px(px(18.0))
            .flex()
            .items_center()
            .rounded(px(PILL_H / 2.0))
            .bg(cinema::soft_fill(theme))
            .text_color(cinema::ink(theme))
            .child(place(name)),
        Address::Typing { .. } => div(),
    }
}

fn field(
    typing: &Address,
    theme: &KinoTheme,
    on_event: &StageEventHandler,
) -> Option<Stateful<Div>> {
    let Address::Typing {
        typed,
        focused,
        sends,
    } = typing
    else {
        return None;
    };
    let press = |event: FilmEvent| {
        let on_event = on_event.clone();
        move || on_event(StageEvent::Film(event.clone()))
    };
    let (focus, cancel) = (
        press(FilmEvent::FocusAddress),
        press(FilmEvent::CancelChange),
    );
    let film = press(FilmEvent::FilmThis);
    let line = render_editable_line(typed, "Address to film", *focused, theme.fg1, theme);
    let line = line.text_size(px(16.0));
    Some(
        div()
            .id("film-address")
            .role(Role::TextInput)
            .aria_label("Address to film")
            .occlude()
            .cursor_text()
            .on_click(move |_, _, _| focus())
            .size_full()
            .pl(px(18.0))
            .pr(px(4.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .rounded(px(FIELD_H / 2.0))
            .bg(if theme.mode.is_dark() {
                hexa(0x17202bff)
            } else {
                theme.bg2
            })
            .text_color(cinema::ink(theme))
            .font_weight(FontWeight::SEMIBOLD)
            .child(div().flex_1().min_w_0().overflow_hidden().child(line))
            .child(
                cinema::button("film-change-cancel", "Cancel", theme)
                    .size(ButtonSize::Medium)
                    .quiet()
                    .on_click(move |_, _, _| cancel()),
            )
            .child(
                cinema::button("film-this", "Film this", theme)
                    .lit(0.9)
                    .disabled(*sends || typed.trim().is_empty())
                    .on_click(move |_, _, _| film()),
            ),
    )
}
