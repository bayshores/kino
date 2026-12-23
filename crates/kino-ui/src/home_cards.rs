//! The three tool cards under Home's prompt box. They show only while the box is selected, when
//! the project pictures have left, and play their clips one after the other.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{Context, Div, RenderImage, Role, SharedString, Window, div, prelude::*, px};

use crate::cinema;
use crate::home_tools::tool_face;
use crate::motion::{MotionSpec, SoftValue, tween_on};
use crate::new_video::{prompt_foot, tool_offer_place};
use crate::stage::{StageEvent, StageEventHandler};
use crate::theme::{KinoTheme, hex};
use crate::tool_browser::{ClipFrame, ToolClip, find_tool, frame_picture};

/// The tools on the cards, left to right, by their id in the tool browser.
pub(crate) const HOME_TOOLS: [&str; 3] = ["animation", "screen", "cutout"];

/// Between the prompt box and the cards, and between two cards.
pub(crate) const CARDS_TOP: f32 = 16.0;
const GAP: f32 = 12.0;
const RADIUS: f32 = 10.0;
/// How far a card comes up as it fades in.
const RISE: f32 = 26.0;
/// The pictures leave and the cards come, and the way back.
const COME: Duration = Duration::from_millis(1000);
const GO: Duration = MotionSpec::TRAVEL;

/// Width and height of one card. Only the window decides it (with the prompt box at its tallest),
/// so typing never resizes a card.
pub(crate) fn card_size(window_w: f32, window_h: f32) -> (f32, f32) {
    let (box_w, foot) = prompt_foot(window_w, window_h);
    let room = (window_h - foot - CARDS_TOP - 8.0).max(0.0);
    let w = ((box_w - GAP * 2.0) / 3.0).min(room * 16.0 / 9.0).floor();
    (w, (w * 9.0 / 16.0).round())
}

/// The card that plays: the one under the pointer, else the one whose turn it is. `last` had the
/// turn before, and `ended` says its clip is over. A picked card has no turn.
fn card_on_turn(
    last: Option<&str>,
    ended: bool,
    hovered: Option<&str>,
    picked: &[String],
) -> Option<&'static str> {
    let free = |id: &&'static str| !picked.iter().any(|other| other == id);
    let find = |id: Option<&str>| HOME_TOOLS.into_iter().find(|own| Some(*own) == id);
    if let Some(id) = find(hovered).filter(free) {
        return Some(id);
    }
    let last = find(last);
    if let Some(id) = last.filter(|id| !ended && free(id)) {
        return Some(id);
    }
    let first = last.map_or(0, |id| {
        HOME_TOOLS.iter().position(|own| *own == id).unwrap_or(0) + 1
    });
    HOME_TOOLS
        .into_iter()
        .cycle()
        .skip(first)
        .take(HOME_TOOLS.len())
        .find(free)
}

/// What a card drops when another takes over in the middle of its clip.
#[derive(Clone)]
struct Dropped {
    id: &'static str,
    picture: Arc<RenderImage>,
}

/// The cards from one frame to the next.
pub(crate) struct HomeCards {
    /// 0 to 1: the prompt box is selected.
    shown: SoftValue,
    turn: Option<&'static str>,
    dropped: Option<Dropped>,
    dropped_a: SoftValue,
}

/// What is drawn of them in this pass.
#[derive(Clone)]
pub(crate) struct CardsView {
    shown: f32,
    open: bool,
    clip: Option<ClipFrame>,
    dropped: Option<(Dropped, f32)>,
}

impl HomeCards {
    pub(crate) fn new() -> Self {
        Self {
            shown: SoftValue::new(0.0, COME),
            turn: None,
            dropped: None,
            dropped_a: SoftValue::fade(0.0, MotionSpec::LEAVE),
        }
    }

    /// Gives the turn to a card. `None` when the cards are not on screen.
    pub(crate) fn play(
        &mut self,
        open: bool,
        hovered: Option<&str>,
        picked: &[String],
        clip: Option<&mut ToolClip>,
    ) -> Option<&'static str> {
        let ended = clip.is_some_and(ToolClip::came_round);
        self.turn = open
            .then(|| card_on_turn(self.turn, ended, hovered, picked))
            .flatten();
        self.turn
    }

    /// Keeps the last picture of a clip that stops early, to fade it into the card's still.
    pub(crate) fn drop_clip(&mut self, clip: &ToolClip) {
        if let Some(picture) = clip.stopped_at() {
            let id = clip.id;
            self.dropped = Some(Dropped { id, picture });
            self.dropped_a.snap(1.0);
            self.dropped_a.set(0.0, crate::motion::now());
        }
    }

    pub(crate) fn view<T>(
        &mut self,
        open: bool,
        clip: Option<&ToolClip>,
        reduce_motion: bool,
        window: &mut Window,
        cx: &mut Context<T>,
    ) -> CardsView {
        let now: Instant = crate::motion::now();
        if open {
            self.shown.set_over(1.0, COME, now);
        } else {
            self.shown.set_over(0.0, GO, now);
        }
        let a = self.dropped_a.sample(window, reduce_motion);
        if a < 0.01
            && let Some(old) = self.dropped.take()
        {
            cx.drop_image(old.picture, Some(window));
        }
        CardsView {
            shown: self.shown.sample(window, reduce_motion).clamp(0.0, 1.0),
            open,
            clip: clip.map(ToolClip::now),
            dropped: self.dropped.clone().map(|old| (old, a)),
        }
    }
}

impl CardsView {
    /// 0 to 1: how far the project pictures are gone. They leave before the cards come.
    pub(crate) fn pictures_away(&self) -> f32 {
        (self.shown / 0.6).min(1.0)
    }

    /// 0 to 1: how far the card at `place` is in. Each comes a little after the one before.
    fn card_in(&self, place: usize) -> f32 {
        ((self.shown - 0.4 - place as f32 * 0.09) / 0.4).clamp(0.0, 1.0)
    }

    /// The row of cards, or `None` while the box is not selected. A click puts a tool into the
    /// prompt box; its place here stays empty until it is taken out again.
    pub(crate) fn draw(
        &self,
        picked: &[String],
        (card_w, card_h): (f32, f32),
        theme: &KinoTheme,
        on_event: Option<&StageEventHandler>,
    ) -> Option<Div> {
        if self.card_in(0) <= 0.0 {
            return None;
        }
        let tools = HOME_TOOLS.into_iter().filter_map(find_tool);
        let cards = tools.enumerate().map(|(place, tool)| {
            let t = self.card_in(place);
            let free = !picked.iter().any(|id| id == tool.id);
            let dropped = self.dropped.as_ref().filter(|(old, _)| old.id == tool.id);
            let face =
                tool_face(tool, self.clip.as_ref(), RADIUS).children(dropped.map(|(old, a)| {
                    let picture = frame_picture(old.picture.clone(), 0, RADIUS);
                    div().absolute().inset_0().opacity(*a).child(picture)
                }));
            let mut card = div()
                .id(SharedString::from(format!("nv-offer-{}", tool.id)))
                .relative()
                .top(px((1.0 - t) * RISE))
                .w(px(card_w))
                .h(px(card_h))
                .rounded(px(RADIUS))
                .bg(hex(0x090d12))
                .opacity(t)
                .child(crate::motion::remember_place(tool_offer_place(tool.id)))
                .child(tween_on(
                    SharedString::from(format!("nv-offer-in-{}", tool.id)),
                    free,
                    move |t| div().absolute().inset_0().opacity(t).child(face),
                ));
            if let Some(on_event) = on_event.filter(|_| self.open && free) {
                let (on_hover, on_event) = (on_event.clone(), on_event.clone());
                let ring = cinema::ink(theme);
                card = card
                    .role(Role::Button)
                    .aria_label(format!("Use {}", tool.title))
                    .aria_description(tool.about)
                    .tab_index(0)
                    .focus_visible(move |s| {
                        s.shadow(vec![
                            gpui::BoxShadow::new(px(0.0), px(0.0), ring).spread_radius(px(3.0)),
                        ])
                    })
                    .cursor_pointer()
                    // The words being typed keep the keyboard.
                    .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                        window.prevent_default();
                    })
                    .on_hover(move |over, _, _| {
                        on_hover(StageEvent::HoverHomeTool(tool.id, *over));
                    })
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        on_event(StageEvent::ToggleHomeTool(tool.id.to_string()));
                    });
            }
            card
        });
        Some(div().flex().gap(px(GAP)).children(cards))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cards_are_real_tools_and_fit_under_the_prompt_box() {
        assert!(HOME_TOOLS.iter().all(|id| find_tool(id).is_some()));
        for (w, h) in [
            (1440.0, 940.0),
            (1280.0, 800.0),
            (800.0, 600.0),
            (640.0, 520.0),
        ] {
            let (card_w, card_h) = card_size(w, h);
            let (box_w, foot) = prompt_foot(w, h);
            assert!(card_w * 3.0 + GAP * 2.0 <= box_w, "{w}x{h}: {card_w}");
            assert!(foot + CARDS_TOP + card_h <= h, "{w}x{h}: {card_h}");
            // Tall enough for the picture and its name.
            assert!(card_h >= 90.0, "{w}x{h}: {card_h}");
        }
    }

    #[test]
    fn cards_play_in_turn_and_the_pointer_takes_over() {
        let none: [String; 0] = [];
        let next = |last, picked: &[String]| card_on_turn(last, true, None, picked);
        assert_eq!(card_on_turn(None, false, None, &none), Some("animation"));
        assert_eq!(next(Some("animation"), &none), Some("screen"));
        assert_eq!(next(Some("screen"), &none), Some("cutout"));
        assert_eq!(next(Some("cutout"), &none), Some("animation"));
        // A clip that still plays keeps its turn, until the pointer is on another card.
        let playing = |hovered| card_on_turn(Some("animation"), false, hovered, &none);
        assert_eq!(playing(None), Some("animation"));
        assert_eq!(playing(Some("cutout")), Some("cutout"));
        // A picked card is an empty place: it is passed over, also under the pointer.
        let screen = ["screen".to_string()];
        assert_eq!(next(Some("animation"), &screen), Some("cutout"));
        assert_eq!(
            card_on_turn(Some("screen"), false, Some("screen"), &screen),
            Some("cutout")
        );
        let all = HOME_TOOLS.map(String::from);
        assert_eq!(next(Some("animation"), &all), None);
    }

    #[test]
    fn the_pictures_are_nearly_gone_when_the_cards_come() {
        let at = |shown| CardsView {
            shown,
            open: true,
            clip: None,
            dropped: None,
        };
        assert_eq!((at(0.0).pictures_away(), at(0.0).card_in(0)), (0.0, 0.0));
        assert_eq!((at(1.0).pictures_away(), at(1.0).card_in(2)), (1.0, 1.0));
        assert!(at(0.4).pictures_away() > 0.6 && at(0.4).card_in(0) == 0.0);
    }
}
