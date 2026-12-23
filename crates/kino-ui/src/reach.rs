//! Controls and words a screen reader (VoiceOver) can find. gpui tells it about an element only
//! when the element has an id and a role, so plain boxes and plain words are silent without these.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui::accesskit::{Action, Node, Role, TextPosition, TextSelection};
use gpui::{
    App, BoxShadow, Div, ElementId, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
    PlatformInput, SharedString, Stateful, Window, point, prelude::*, px,
};

use crate::state::AppState;
use crate::theme::KinoTheme;

/// For a box with an id that a person clicks.
pub trait Reach: StatefulInteractiveElement + Styled {
    /// Says what the control is and what it does, and lets Tab stop on it, with a line inside its
    /// edge while the keyboard is on it. A mouse click leaves the keyboard where it was, so the
    /// next Enter goes to the note being typed and does not press this again.
    fn control(self, role: Role, name: impl Into<SharedString>, theme: &KinoTheme) -> Self {
        let ring = ring(theme);
        self.role(role)
            .aria_label(name)
            .tab_index(0)
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .focus_visible(move |s| s.shadow(ring))
    }

    /// The same press from the keyboard or a screen reader, for a control that already acts when
    /// the mouse button goes down. The mouse's own click is left out, so nothing happens twice.
    fn also_by_key(self, act: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_click(move |event, window, cx| {
            if event.is_keyboard() {
                act(window, cx);
            }
        })
    }
}

/// The line inside a control's edge while the keyboard is on it.
pub fn ring(theme: &KinoTheme) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.0), px(0.0), theme.fg0)
            .spread_radius(px(2.0))
            .inset(),
    ]
}

impl<E: StatefulInteractiveElement + Styled> Reach for E {}

/// Words on screen that a screen reader reads too. `id` must differ from the words beside it.
pub fn words(id: impl Into<ElementId>, words: impl Into<SharedString>) -> gpui::Text {
    gpui::Text::new(id.into(), words.into())
}

/// The same for words that never change where they stand (a title, a question, a fact): they are
/// their own id.
pub fn says(text: impl Into<SharedString>) -> gpui::Text {
    let text = text.into();
    words(SharedString::from(format!("says {text}")), text)
}

/// A box over the rest of the window that a screen reader calls a dialog, with its title.
pub fn dialog(el: Div, title: impl Into<SharedString>) -> Stateful<Div> {
    el.id("dialog").role(Role::Dialog).aria_label(title)
}

/// What a screen reader says by itself when it happens: a problem, a question from the agent, a
/// saved film. The buttons that answer are found by moving to them.
pub fn news(state: &AppState) -> Option<String> {
    if let Some(problem) = crate::panel_problem::problem_of(state) {
        return Some(problem.words);
    }
    if let Some(ask) = &state.decision {
        let choices: Vec<_> = ask.options.iter().map(|o| o.title.trim()).collect();
        return Some(format!("{} {}", ask.question.trim(), choices.join(", ")));
    }
    if let Some(shoot) = state.filming.as_ref().filter(|_| state.films_on_stage()) {
        return Some(crate::stage_shoot::spoken(shoot));
    }
    (state.render_done.as_ref()).map(|film| format!("Saved. {}", film.facts()))
}

/// Makes `el` a slider to a screen reader: `name`, where it stands in words, and what one step
/// up or down does.
pub fn slider(
    el: Stateful<Div>,
    name: impl Into<SharedString>,
    now: impl Into<SharedString>,
    step: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let up = Rc::new(step);
    let down = Rc::clone(&up);
    el.role(Role::Slider)
        .aria_label(name)
        .aria_value(now)
        .on_a11y_action(Action::Increment, move |_, window, cx| up(true, window, cx))
        .on_a11y_action(Action::Decrement, move |_, window, cx| {
            down(false, window, cx)
        })
}

/// How many characters of `line` stand before this byte.
fn chars_before(line: &str, byte: usize) -> usize {
    line.char_indices().take_while(|(at, _)| *at < byte).count()
}

/// One line of a text field as a screen reader's text run.
fn run_of(line: &str) -> Node {
    let mut run = Node::new(Role::TextRun);
    run.set_character_lengths(
        line.chars()
            .map(|c| c.len_utf8() as u8)
            .collect::<Vec<u8>>(),
    );
    run.set_value(line.to_string());
    run
}

/// Presses the mouse at the end of a field, which is how a person puts the keyboard in it.
fn press(at: gpui::Point<gpui::Pixels>, window: &mut Window, cx: &mut App) {
    let modifiers = Modifiers::default();
    let down = PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: at,
        modifiers,
        click_count: 1,
        first_mouse: false,
    });
    let up = PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: at,
        modifiers,
        click_count: 1,
    });
    window.dispatch_event(down, cx);
    window.dispatch_event(up, cx);
}

/// Makes `el` a text field to a screen reader: `name`, the `text` typed so far, the selected
/// bytes and the caret. While `focused` it is where the typing goes.
pub fn text_field(
    el: Div,
    id: ElementId,
    name: &str,
    text: &str,
    focused: bool,
    (selected, caret): (Range<usize>, usize),
    lines: bool,
) -> Stateful<Div> {
    let end = Rc::new(Cell::new(None));
    let measured = Rc::clone(&end);
    let to_field = move |window: &mut Window, cx: &mut gpui::App| {
        if let Some(at) = end.get().filter(|_| !focused) {
            press(at, window, cx);
        }
    };
    let on_press = to_field.clone();
    let text = text.to_string();
    let anchor = if caret == selected.start {
        selected.end
    } else {
        selected.start
    };
    let role = if lines {
        Role::MultilineTextInput
    } else {
        Role::TextInput
    };
    el.on_children_prepainted(move |boxes, window, _| {
        // Only the part of the field on screen can be pressed.
        let shown = boxes.into_iter().reduce(|a, b| a.union(&b));
        let shown = shown.map(|b| b.intersect(&window.content_mask().bounds));
        let shown = shown.filter(|b| b.size.width > px(4.0) && b.size.height > px(4.0));
        measured.set(shown.map(|b| b.bottom_right() - point(px(2.0), px(2.0))));
    })
    .id(id)
    .role(role)
    .aria_label(name.to_string())
    .aria_value(text.clone())
    .when(focused, |el| el.aria_active_descendant())
    .on_a11y_action(Action::Focus, move |_, window, cx| to_field(window, cx))
    .on_a11y_action(Action::Click, move |_, window, cx| on_press(window, cx))
    .a11y_synthetic_children(move |tree| {
        let (mut from, mut to) = (None, None);
        let mut start = 0;
        for (at, line) in text
            .split_inclusive('\n')
            .chain(empty_end(&text))
            .enumerate()
        {
            let id = tree.synthetic_node_id(at);
            let end = start + line.len();
            // A place right after a line break is the start of the next line.
            let here = |byte: usize| {
                (byte >= start && (byte < end || (byte == end && !line.ends_with('\n')))).then(
                    || TextPosition {
                        node: id,
                        character_index: chars_before(line, byte - start),
                    },
                )
            };
            from = from.or(here(anchor));
            to = to.or(here(caret));
            tree.push_child(id, run_of(line));
            start = end;
        }
        if let (true, Some(anchor), Some(focus)) = (focused, from, to) {
            tree.parent_node()
                .set_text_selection(TextSelection { anchor, focus });
        }
    })
}

/// The empty last line of text that is empty or ends with a line break.
fn empty_end(text: &str) -> Option<&'static str> {
    (text.is_empty() || text.ends_with('\n')).then_some("")
}
