//! The choices under the film while the agent asks the person to pick one by eye: a name, its
//! picture and its Pick button each. The pointer over one plays it on the big picture.

use std::sync::Arc;

use gpui::{Div, FontWeight, RenderImage, SharedString, div, prelude::*, px};

use crate::cinema::{self, ButtonSize};
use crate::lettering::Ink;
use crate::stage::{FILM_SIDE, StageEvent, StageEventHandler};
use crate::state::DecisionPayload;
use crate::theme::{KinoTheme, hexa};

const GAP: f32 = 16.0;
const NAME_H: f32 = 24.0;
const BUTTON_H: f32 = 44.0;
const RADIUS: f32 = 8.0;

/// What is drawn; kept while it fades out.
#[derive(Clone)]
pub struct ChoiceParts {
    pub decision: DecisionPayload,
    /// One place per choice. The outer `None` is a choice that has no clip at all.
    pub pictures: Vec<Option<Option<Arc<RenderImage>>>>,
    /// The side panel is shut, so the question is asked here.
    pub ask_here: bool,
}

/// Width and height of a choice's picture in an area of `(w, h)` with `count` choices.
fn picture_size((w, h): (f32, f32), count: usize, ask_here: bool) -> (f32, f32) {
    let count = count.max(1) as f32;
    let room = w - 2.0 * FILM_SIDE - GAP * (count - 1.0);
    // Two choices do not get larger than three would: the film above stays the big picture.
    let width = (room / count).clamp(60.0, 420.0);
    let words = if ask_here { 34.0 } else { 0.0 };
    let left = h - 12.0 - words - NAME_H - 8.0 - 12.0 - BUTTON_H - 14.0;
    (width, (width * 9.0 / 16.0).min(left).max(40.0))
}

pub fn choices(
    parts: &ChoiceParts,
    theme: &KinoTheme,
    (w, h): (f32, f32),
    t: f32,
    on_event: &StageEventHandler,
) -> Div {
    let ink = cinema::ink(theme);
    let decision = &parts.decision;
    let watched = decision.watched_index;
    let (pic_w, pic_h) = picture_size((w, h), decision.options.len(), parts.ask_here);
    let mut row = div().flex().gap(px(GAP));
    for (index, option) in decision.options.iter().enumerate() {
        let picture = parts.pictures.get(index).cloned().flatten();
        let (watch, pick) = (on_event.clone(), on_event.clone());
        let label = if option.pick_label.trim().is_empty() {
            format!("Pick {}", option.letter)
        } else {
            option.pick_label.clone()
        };
        let mut column = div()
            .id(SharedString::from(format!("decision-watch-{index}")))
            .w(px(pic_w))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .on_hover(move |over, _, _| {
                if *over {
                    watch(StageEvent::WatchDecisionOption(index));
                }
            })
            .child(
                div()
                    .h(px(NAME_H))
                    .px(px(2.0))
                    .text_size(px(if pic_w < 220.0 { 15.0 } else { 18.0 }))
                    .line_height(px(NAME_H))
                    .font_weight(FontWeight::SEMIBOLD)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(option.title.clone()),
            );
        column = match picture {
            Some(picture) => column.child(
                div()
                    .relative()
                    .mt(px(8.0))
                    .w(px(pic_w))
                    .h(px(pic_h))
                    .rounded(px(RADIUS))
                    .bg(hexa(0x00000052))
                    .child(crate::motion::presence_keep(
                        ("choice-picture", index),
                        picture,
                        |picture, shown| {
                            crate::timeline_paint::cover_picture(picture, RADIUS)
                                .absolute()
                                .inset_0()
                                .opacity(shown)
                        },
                    ))
                    .child(crate::motion::tween_on(
                        ("choice-watched", index),
                        index == watched,
                        move |on| {
                            div()
                                .absolute()
                                .inset(px(-2.0))
                                .rounded(px(RADIUS + 2.0))
                                .border_2()
                                .border_color(ink.opacity(on))
                        },
                    )),
            ),
            // Nothing was made to look at: its words say what it is.
            None => column.child(
                div()
                    .mt(px(8.0))
                    .h(px(pic_h))
                    .px(px(2.0))
                    .overflow_hidden()
                    .text_size(px(15.0))
                    .line_height(px(21.0))
                    .child(option.detail.clone()),
            ),
        };
        row = row.child(
            column.child(
                div().mt(px(12.0)).child(
                    cinema::button(
                        SharedString::from(format!("decision-pick-{index}")),
                        label,
                        theme,
                    )
                    .size(ButtonSize::Large)
                    .wide()
                    .glow(Ink::wait().accent)
                    .lit(0.6)
                    .spoken(format!("Pick {}, {}", option.letter, option.title))
                    .on_click(move |_, _, _| pick(StageEvent::PickDecisionOption(index))),
                ),
            ),
        );
    }
    div()
        .absolute()
        .left_0()
        .bottom_0()
        .w(px(w))
        .h(px(h))
        .px(px(FILM_SIDE))
        .pt(px(12.0))
        .opacity(t)
        .occlude()
        .text_color(ink)
        .when(parts.ask_here, |el| {
            el.child(
                div()
                    .h(px(34.0))
                    .px(px(2.0))
                    .text_size(px(20.0))
                    .line_height(px(26.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(crate::reach::says(decision.question.clone())),
            )
        })
        .child(row)
}

#[cfg(test)]
mod tests {
    use super::{FILM_SIDE, picture_size};

    #[test]
    fn three_choices_stand_side_by_side_in_every_window() {
        // The timeline's room at 1440x940, and what a small window leaves.
        assert_eq!(
            picture_size((1120.0, 310.0), 3, false),
            ((1120.0 - 2.0 * FILM_SIDE - 2.0 * 16.0) / 3.0, 196.0)
        );
        let (w, h) = picture_size((540.0, 250.0), 3, true);
        assert!(w * 3.0 + 2.0 * 16.0 < 540.0 && h > 80.0);
    }
}
