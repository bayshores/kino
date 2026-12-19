//! Words in the chat a person can select: drag across them, double-click a word or
//! triple-click the whole message. Cmd+C copies the selection and Reply quotes it.
//!
//! One selection at a time, kept here between frames. Once the selected words are laid out each
//! frame they hand in their newest layout, so a drag maps the pointer to the words as drawn now
//! (the chat may scroll while you drag).

use std::cell::RefCell;
use std::ops::Range;

use gpui::{
    App, CursorStyle, ElementId, HighlightStyle, Hsla, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, Pixels, Point, SharedString, StyledText, TextLayout, Window, div, prelude::*,
};

struct Selection {
    key: SharedString,
    text: SharedString,
    layout: TextLayout,
    anchor: usize,
    head: usize,
    dragging: bool,
}

impl Selection {
    fn range(&self) -> Range<usize> {
        let (a, b) = (
            char_floor(&self.text, self.anchor),
            char_floor(&self.text, self.head),
        );
        a.min(b)..a.max(b)
    }
}

thread_local! {
    static SELECTION: RefCell<Option<Selection>> = const { RefCell::new(None) };
}

/// `text` as words that can be selected, with the selected part marked in `mark`. `key` names
/// these words among all others (a message id), so a selection survives a redraw.
pub fn selectable(
    key: impl Into<SharedString>,
    text: impl Into<SharedString>,
    mark: Hsla,
) -> impl IntoElement {
    let key = key.into();
    let text = text.into();
    let mut styled = StyledText::new(text.clone());
    let layout = styled.layout().clone();
    let marked = SELECTION.with_borrow_mut(|sel| match sel {
        Some(sel) if sel.key == key => {
            sel.text = text.clone();
            Some(sel.range())
        }
        _ => None,
    });
    if let Some(range) = marked.filter(|r| !r.is_empty()) {
        styled = styled.with_highlights([(
            range,
            HighlightStyle {
                background_color: Some(mark),
                ..Default::default()
            },
        )]);
    }
    let fresh = layout.clone();
    let fresh_key = key.clone();
    div()
        // Laid out now: a drag may read this layout from here on.
        .on_children_prepainted(move |_, _, _| {
            SELECTION.with_borrow_mut(|sel| {
                if let Some(sel) = sel.as_mut().filter(|s| s.key == fresh_key) {
                    sel.layout = fresh.clone();
                }
            });
        })
        .id(ElementId::Name(SharedString::from(format!("select-{key}"))))
        .cursor(CursorStyle::IBeam)
        .on_mouse_down(
            MouseButton::Left,
            move |event: &MouseDownEvent, window, cx| {
                let at = index_at(&layout, event.position);
                let (anchor, head) = match event.click_count {
                    2 => word_around(&text, at),
                    n if n >= 3 => (0, text.len()),
                    _ => (at, at),
                };
                SELECTION.set(Some(Selection {
                    key: key.clone(),
                    text: text.clone(),
                    layout: layout.clone(),
                    anchor,
                    head,
                    dragging: event.click_count < 2,
                }));
                cx.stop_propagation();
                window.refresh();
            },
        )
        .child(styled)
}

/// Lets a drag that started on selectable words keep selecting while the pointer moves
/// anywhere over `el` (the whole chat list), and a click on empty space there clear it.
pub fn track_drag<E: InteractiveElement>(el: E) -> E {
    el.on_mouse_move(|event: &MouseMoveEvent, window: &mut Window, _: &mut App| {
        if drag_to(
            event.position,
            event.pressed_button == Some(MouseButton::Left),
        ) {
            window.refresh();
        }
    })
    .on_mouse_up(MouseButton::Left, |_, _, _| stop_drag())
    .on_mouse_down(MouseButton::Left, |_, window, _| {
        if clear() {
            window.refresh();
        }
    })
}

fn drag_to(position: Point<Pixels>, pressed: bool) -> bool {
    SELECTION.with_borrow_mut(|sel| {
        let Some(sel) = sel.as_mut().filter(|s| s.dragging) else {
            return false;
        };
        if !pressed {
            sel.dragging = false;
            return false;
        }
        let head = index_at(&sel.layout, position);
        let moved = head != sel.head;
        sel.head = head;
        moved
    })
}

fn stop_drag() {
    SELECTION.with_borrow_mut(|sel| {
        if let Some(sel) = sel.as_mut() {
            sel.dragging = false;
        }
    });
}

/// The selected words, if any are selected.
pub fn selected_text() -> Option<String> {
    SELECTION.with_borrow(|sel| {
        let sel = sel.as_ref()?;
        let range = sel.range();
        (!range.is_empty()).then(|| sel.text[range].to_string())
    })
}

/// The selected words when they lie in the words named `key`.
pub fn selected_in(key: &str) -> Option<String> {
    SELECTION
        .with_borrow(|sel| sel.as_ref().is_some_and(|s| s.key.as_ref() == key))
        .then(selected_text)
        .flatten()
}

/// Drops the selection; true when there was one.
pub fn clear() -> bool {
    SELECTION.with_borrow_mut(|sel| sel.take().is_some())
}

/// The byte under `position`, or the nearest one; `layout` was laid out (see `selectable`).
fn index_at(layout: &TextLayout, position: Point<Pixels>) -> usize {
    layout
        .index_for_position(position)
        .unwrap_or_else(|nearest| nearest)
}

/// The largest char boundary in `text` at or before `at`.
fn char_floor(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// The word around byte `at`: letters, digits and the marks inside words and links.
fn word_around(text: &str, at: usize) -> (usize, usize) {
    let at = char_floor(text, at);
    let in_word = |c: char| !c.is_whitespace();
    let start = text[..at]
        .char_indices()
        .rev()
        .find(|&(_, c)| !in_word(c))
        .map_or(0, |(i, c)| i + c.len_utf8());
    let end = text[at..]
        .char_indices()
        .find(|&(_, c)| !in_word(c))
        .map_or(text.len(), |(i, _)| at + i);
    (start, end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_double_click_takes_the_whole_word_or_link() {
        let text = "use https://x.com/a?b=1 now";
        assert_eq!(word_around(text, 6), (4, 23));
        assert_eq!(word_around(text, 0), (0, 3));
        assert_eq!(word_around(text, text.len()), (24, 27));
        assert_eq!(char_floor("née", 2), 1);
    }
}
