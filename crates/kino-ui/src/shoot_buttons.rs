//! The buttons at the right end of the filming row.

use gpui::{Div, IntoElement, div, prelude::*, px};
use kino_agent::shoot_screen::ShootButton;

use crate::cinema::{self, ButtonSize};
use crate::motion::key_fade;
use crate::stage::{FilmEvent, StageEvent, StageEventHandler};
use crate::theme::KinoTheme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    Pause,
    GoOn,
    Over,
    Stop,
    ToVideo,
    Again,
    ToFilming,
    Rest,
    /// The address did not open: try it once more.
    Retry,
}

/// How much of its words the row can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Room {
    /// The camera and the buttons, both as small as they get.
    Least,
    /// No words between the camera and the buttons of a running shoot.
    Little,
    /// Short words on the buttons.
    Short,
    /// Whole buttons, but not all of what kino does.
    Tight,
    Full,
}

impl Room {
    pub fn of(w: f32) -> Self {
        match w {
            w if w < 440.0 => Self::Least,
            w if w < 530.0 => Self::Little,
            w if w < 596.0 => Self::Short,
            w if w < 740.0 => Self::Tight,
            _ => Self::Full,
        }
    }
}

impl Press {
    /// Its name in the row, and how strongly it is lit. Pause and Go on share one place.
    fn place(self) -> (&'static str, f32) {
        match self {
            Self::Pause | Self::GoOn => ("shoot-pause", 0.0),
            Self::Over => ("shoot-over", 0.0),
            Self::Stop => ("shoot-stop", 0.0),
            Self::ToVideo => ("shoot-to-video", 0.0),
            Self::Again => ("shoot-again", 0.0),
            Self::ToFilming => ("shoot-to-filming", 0.9),
            Self::Rest => ("shoot-rest", 0.9),
            Self::Retry => ("shoot-retry", 0.9),
        }
    }

    /// The whole words, and the ones for a narrow row.
    fn words(self) -> (&'static str, &'static str) {
        match self {
            Self::Pause => ("Pause", "Pause"),
            Self::GoOn => ("Go on", "Go on"),
            Self::Over => ("Start clip over", "Over"),
            Self::Stop => ("Stop filming", "Stop"),
            Self::ToVideo => ("Back to the video", "Video"),
            Self::Again => ("Film it again", "Again"),
            Self::ToFilming => ("Back to filming", "Back"),
            Self::Rest => ("Film the rest", "The rest"),
            Self::Retry => ("Try again", "Again"),
        }
    }

    fn event(self) -> FilmEvent {
        match self {
            Self::Pause => FilmEvent::Steer(ShootButton::Pause),
            Self::GoOn => FilmEvent::Steer(ShootButton::GoOn),
            Self::Over => FilmEvent::Steer(ShootButton::Again),
            Self::Stop => FilmEvent::Steer(ShootButton::Stop),
            Self::ToVideo => FilmEvent::BackToVideo,
            Self::Again => FilmEvent::WatchedAgain,
            Self::ToFilming => FilmEvent::BackToFilming,
            Self::Rest | Self::Retry => FilmEvent::FilmTheRest,
        }
    }
}

/// How many buttons at the right end are in both rows, each in the same place.
fn staying(old: &[Press], new: &[Press]) -> usize {
    let pairs = old.iter().rev().zip(new.iter().rev());
    pairs
        .take_while(|(old, new)| old.place().0 == new.place().0)
        .count()
}

/// Buttons that stay keep their place. The others fade over each other at the right end, and the
/// ones that leave cannot be pressed.
pub fn buttons(
    presses: &[(Press, bool)],
    theme: &KinoTheme,
    room: Room,
    on_event: &StageEventHandler,
) -> impl IntoElement + use<> {
    let key: Vec<Press> = presses.iter().map(|(press, _)| *press).collect();
    let presses = presses.to_vec();
    let (theme, on_event) = (*theme, on_event.clone());
    key_fade("shoot-buttons", key, move |old, new, t| {
        let old = old.unwrap_or_default();
        let stay = staying(&old, &new);
        let leaving = old.iter().enumerate().map(|(at, press)| {
            let shows = at + stay < old.len();
            div()
                .pl(px(8.0))
                .opacity(if shows { 1.0 - t } else { 0.0 })
                .child(button(*press, ("left", press.place().0), &theme, room))
        });
        let leaving = (t < 1.0).then(|| {
            div()
                .absolute()
                .top_0()
                .right_0()
                .h_full()
                .flex()
                .items_center()
                .children(leaving)
        });
        let count = presses.len();
        let there = presses.into_iter().enumerate().map(|(at, (press, ready))| {
            let (id, on_event) = (press.place().0, on_event.clone());
            div()
                .debug_selector(|| id.into())
                .pl(px(8.0))
                .opacity(if at + stay < count { t } else { 1.0 })
                .child(
                    button(press, ("button", id), &theme, room)
                        .disabled(!ready)
                        .on_click(move |_, _, _| on_event(StageEvent::Film(press.event()))),
                )
        });
        row_end().children(leaving).children(there)
    })
}

fn row_end() -> Div {
    div().relative().flex_shrink_0().flex().items_center()
}

fn button(
    press: Press,
    id: (&'static str, &'static str),
    theme: &KinoTheme,
    room: Room,
) -> cinema::Button {
    let (words, short) = press.words();
    let id = gpui::SharedString::from(format!("{} {}", id.0, id.1));
    let button = cinema::button(id, if room < Room::Tight { short } else { words }, theme)
        .spoken(words)
        .lit(press.place().1);
    let least = room == Room::Least;
    let button = match press {
        Press::Pause | Press::GoOn => button.width(if least { 64.0 } else { 74.0 }),
        _ => button,
    };
    if least {
        button.size(ButtonSize::Small)
    } else {
        button
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_button_stays_only_where_it_already_was() {
        use Press::*;
        let films = [Pause, Over, Stop];
        assert_eq!(staying(&films, &[GoOn, Over, Stop]), 3);
        assert_eq!(staying(&films, &[Stop]), 1);
        assert_eq!(staying(&films, &[Again, ToFilming]), 0);
        assert_eq!(staying(&[ToVideo, Rest], &[ToVideo]), 0);
    }
}
