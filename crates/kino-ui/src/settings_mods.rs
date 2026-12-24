//! Mods, the extras kino can add to itself: their tile on the Settings page and their panel. Each
//! one is drawn as a card for a slot: solid when it is installed, clear when it is not, and full
//! up to its middle when half of it is here.

use gpui::{AnyElement, App, Div, SharedString, Window, div, prelude::*, px};
use kino_agent::mods::{Mod, ModState};

use crate::motion::{key_fade, lerp, tween};
use crate::settings::{Rect, SettingsEvent};
use crate::settings_faces::{Age, Pen, cut_off, drawing, ease, rounded_corners};
use crate::settings_panels::{button, rows, setting_row, side_by_side, word};
use crate::settings_tiles::{Inks, TileFace, inks, plain, room};
use crate::state::AppState;
use crate::theme::KinoTheme;

/// How much of a mod is here, from 0 to 1.
fn part(one: &Mod) -> f32 {
    match one.state {
        ModState::Installed => 1.0,
        ModState::Installing(percent) => f32::from(percent) / 100.0,
        ModState::Out | ModState::Failed(_) => 0.0,
    }
}

/// A card's size without its three pins, which stand `PINS` under it.
const CARD: (f32, f32) = (38.0, 60.0);
const PINS: f32 = 8.0;
/// The least room between two cards on the tile.
const APART: f32 = 4.0;

/// A card with its top at `y`, `w` wide and `k` times its height; `part` of it is solid, from its
/// foot up.
fn card(pen: &mut Pen, y: f32, w: f32, k: f32, part: f32, c: Inks) {
    let h = CARD.1 * k;
    let solid = part > 0.999;
    for i in 0..3 {
        let x = w * (0.2 + 0.23 * i as f32);
        pen.block((x, y + h, w * 0.14, PINS * k), 2.0, c.of(solid));
    }
    // A box without its upper right corner.
    let whole = rounded_corners(w, h, 5.0 * k);
    let whole = cut_off(&whole, |(x, y)| w - x + y - w * 0.26);
    let mut fill = |from: f32, solid: bool| {
        let kept = cut_off(&whole, |(_, y)| y - from);
        let placed: Vec<_> = kept.iter().map(|at| (at.0, at.1 + y)).collect();
        if placed.len() > 2 {
            pen.polygon(&placed, c.of(solid));
        }
    };
    fill(0.0, solid);
    if part > 0.0 && !solid {
        fill(h * (1.0 - part), true);
    }
    let label = (w * 0.17, y + h * 0.42, w * 0.66, h * 0.36);
    let on_card = if solid {
        c.on_pale.opacity(0.82)
    } else {
        c.clear
    };
    pen.block(label, 3.0 * k, on_card);
}

const RACK_SECS: f32 = 0.8;
/// And how long one of them takes.
const CARD_SECS: f32 = 0.4;

/// How far card `i` of `all` is on its way out of its place: each goes slowly and comes back fast,
/// one after another, and the last one is back when the time is over.
fn nudge_at(i: usize, all: usize, age: Age) -> f32 {
    let after = (RACK_SECS - CARD_SECS) * i as f32 / (all.max(2) - 1) as f32;
    let t = age.map_or(0.0, |age| (age - after) / CARD_SECS);
    if t < 0.65 {
        ease(t / 0.65)
    } else {
        1.0 - ((t - 0.65) / 0.35).min(1.0).powi(2)
    }
}

/// How wide a card is where each has `place` for itself.
fn card_width(place: f32, k: f32) -> f32 {
    (CARD.0 * k).min(place - APART)
}

/// The mods in a row: the installed ones stand in their slots, the others wait over theirs.
pub(crate) fn mods_face(rect: Rect, state: &AppState, theme: &KinoTheme) -> TileFace {
    let c = inks(theme);
    let on = (state.mods.iter())
        .filter(|one| one.state == ModState::Installed)
        .count();
    let fact = match (state.mods.len(), on) {
        (0, _) => "Checking".to_string(),
        (_, 0) => "None installed yet".to_string(),
        (all, on) if all == on => format!("All {all} installed"),
        (all, on) => format!("{on} of {all} installed"),
    };
    let (w, h) = room(rect);
    // Drawn for a height of 94.
    let k = (h / 94.0).min(1.0);
    let h = 94.0 * k;
    let all = state.mods.len();
    let place = w / all.max(1) as f32;
    let card_w = card_width(place, k);
    let cards: Vec<_> = (state.mods.iter())
        .map(|one| (format!("mods-card-{}", one.key), part(one)))
        .collect();
    plain(RACK_SECS, fact, move |age| {
        let slots = drawing(h, move |pen| {
            pen.block((0.0, 80.0 * k, pen.w, 14.0 * k), 5.0 * k, c.clear);
        });
        let cards = cards.into_iter().enumerate().map(move |(i, (id, part))| {
            let nudge = nudge_at(i, all, age);
            let shown = tween(SharedString::from(id), part, move |part| {
                // An installed one lifts and clicks back in; the others dip toward their slots.
                let y = lerp(2.0, 18.0, part) + lerp(8.0, -12.0, part) * nudge;
                drawing(h, move |pen| card(pen, y * k, card_w, k, part, c))
            });
            div()
                .absolute()
                .top_0()
                .left(px((i as f32 + 0.5) * place - card_w / 2.0))
                .w(px(card_w))
                .child(shown)
        });
        div()
            .relative()
            .w_full()
            .child(slots)
            .children(cards)
            .into_any_element()
    })
}

/// Every mod with what it does, its size and its one button.
pub(crate) fn mods_panel<F>(state: &AppState, theme: &KinoTheme, on_event: &F) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let list = rows().gap(px(20.0));
    if state.mods.is_empty() {
        return list.child(word("Checking"));
    }
    list.children(state.mods.iter().map(|one| mod_row(one, theme, on_event)))
}

fn mod_row<F>(one: &Mod, theme: &KinoTheme, on_event: &F) -> AnyElement
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    /// The card's size here, next to the words.
    const K: f32 = 0.9;
    let c = inks(theme);
    let picture = tween(
        SharedString::from(format!("mods-row-{}", one.key)),
        part(one),
        move |part| {
            drawing((CARD.1 + PINS) * K, move |pen| {
                card(pen, 0.0, CARD.0 * K, K, part, c)
            })
        },
    );
    let install = SettingsEvent::InstallMod(one.key);
    let remove = SettingsEvent::RemoveMod(one.key);
    let (note, act) = match &one.state {
        ModState::Out => (one.does, Some(("Install", install))),
        ModState::Installing(_) => (one.does, None),
        ModState::Installed => (one.does, Some(("Remove", remove))),
        ModState::Failed(why) => (why.as_str(), Some(("Try again", install))),
    };
    let size = match one.state {
        ModState::Installing(percent) => format!("{percent}% of {} MB", one.mb),
        _ => format!("{} MB", one.mb),
    };
    let can_act = act.is_some();
    let act = act.map(|(label, event)| {
        let act = button(format!("mod-{}", one.key), label, event, theme, on_event)
            .width(98.0)
            .spoken(format!("{label} {}", one.title));
        div()
            .debug_selector(|| format!("mod-{}", one.key))
            .child(act)
    });
    let side = side_by_side().gap(px(18.0)).child(word(size)).children(act);
    let side = key_fade(
        SharedString::from(format!("mods-side-{}", one.key)),
        can_act,
        move |_, _, shown| side.opacity(shown),
    );
    div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(24.0))
        .child(div().w(px(CARD.0 * K)).flex_shrink_0().child(picture))
        .child(div().flex_1().min_w_0().child(setting_row(
            one.title,
            Some(SharedString::from(note.to_string())),
            side,
        )))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    #[test]
    fn cards_are_nudged_one_after_another_and_come_to_rest() {
        assert_eq!(nudge_at(0, 5, None), 0.0);
        let early = (nudge_at(0, 5, Some(0.26)), nudge_at(4, 5, Some(0.26)));
        assert!(early.0 > 0.99 && early.1 == 0.0, "{early:?}");
        for all in 1..=10 {
            let mut left = (0..all).map(|i| nudge_at(i, all, Some(RACK_SECS)));
            assert!(left.all(|nudge| nudge < 0.001), "{all} cards");
        }
    }

    #[test]
    fn any_number_of_cards_stands_side_by_side() {
        // The room in a tile of a 1060 px window, the narrowest with four in a row, and a wide one.
        for (room, all) in [193.0, 248.0]
            .into_iter()
            .flat_map(|w| (1..=10).map(move |n| (w, n)))
        {
            let place = room / all as f32;
            let w = card_width(place, 1.0);
            assert!(
                w >= 14.0 && w <= place - APART,
                "{all} cards in {room}: {w}"
            );
        }
        assert_eq!(card_width(248.0 / 5.0, 1.0), CARD.0, "five keep their size");
    }

    struct Panel {
        state: AppState,
        asked: Rc<RefCell<Vec<SettingsEvent>>>,
    }

    impl Render for Panel {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let asked = Rc::clone(&self.asked);
            let ask = move |event, _: &mut Window, _: &mut App| asked.borrow_mut().push(event);
            let panel = mods_panel(&self.state, &KinoTheme::dark(), &ask);
            div().w(px(900.0)).child(panel)
        }
    }

    #[gpui::test]
    fn one_press_installs_or_removes_a_mod(cx: &mut gpui::TestAppContext) {
        let mut state = AppState::default();
        let one = |key, state| Mod {
            key,
            title: "A mod",
            does: "Does one thing.",
            mb: 20,
            state,
        };
        state.mods = vec![
            one("a", ModState::Out),
            one("b", ModState::Installing(43)),
            one("c", ModState::Installed),
            one("d", ModState::Failed("No internet.".into())),
        ];
        let asked = Rc::<RefCell<Vec<SettingsEvent>>>::default();
        let sent = Rc::clone(&asked);
        cx.update(|cx| cx.set_reduce_motion(true));
        let (_, cx) = cx.add_window_view(|_, _| Panel { state, asked });
        assert!(cx.debug_bounds("mod-b").is_none(), "nothing to press yet");
        for name in ["mod-a", "mod-c", "mod-d"] {
            let act = cx.debug_bounds(name).expect(name);
            cx.simulate_click(act.center(), gpui::Modifiers::default());
        }
        let want = [
            SettingsEvent::InstallMod("a"),
            SettingsEvent::RemoveMod("c"),
            SettingsEvent::InstallMod("d"),
        ];
        assert_eq!(*sent.borrow(), want);
    }
}
