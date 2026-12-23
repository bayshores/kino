//! Words in the chat a person can select: drag across them, double-click a word or
//! triple-click the whole block. Cmd+C copies the selection and Reply quotes it.
//!
//! One selection at a time, kept here between frames. Once the selected words are laid out each
//! frame they hand in their newest layout, so a drag maps the pointer to the words as drawn now
//! (the chat may scroll while you drag). Supports styled Markdown runs (bold, italic, inline
//! code font overrides) and clickable link ranges without interfering with drag selection.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, CursorStyle, ElementId, HighlightStyle, Hsla, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, SharedString, StyledText, TextLayout, Window, div,
    prelude::*,
};

struct Selection {
    /// Owning chat message id (shared across all Markdown blocks in one message).
    owner: SharedString,
    /// Unique element key for the specific text block holding the selection.
    key: SharedString,
    text: SharedString,
    layout: TextLayout,
    anchor: usize,
    head: usize,
    dragging: bool,
    /// Link index pressed on mouse-down, fired on mouse-up only when the click did not drag.
    pressed_link: Option<usize>,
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

/// Which selectable text block currently has the pointer hovering over a link.
struct HoveredLink {
    key: SharedString,
    link_idx: usize,
}

thread_local! {
    static SELECTION: RefCell<Option<Selection>> = const { RefCell::new(None) };
    static HOVERED_LINK: RefCell<Option<HoveredLink>> = const { RefCell::new(None) };
}

/// A clickable byte range inside a rich selectable text block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkRange {
    pub range: Range<usize>,
    pub target: String,
}

/// `text` as words that can be selected, with the selected part marked in `mark`. `key` names
/// these words among all others (a message id), so a selection survives a redraw.
pub fn selectable(
    key: impl Into<SharedString>,
    text: impl Into<SharedString>,
    mark: Hsla,
) -> impl IntoElement {
    let key = key.into();
    selectable_rich(
        key.clone(),
        key,
        text,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        mark,
        |_, _, _| {},
    )
}

/// Rich styled `text` that supports drag selection, double/triple-click selection, font family
/// overrides (for inline code), and clickable link ranges.
///
/// `owner` is the chat message id (so `selected_in(msg_id)` works across every block in the
/// message), while `key` uniquely identifies this individual block.
#[allow(clippy::too_many_arguments)]
pub fn selectable_rich<F>(
    owner: impl Into<SharedString>,
    key: impl Into<SharedString>,
    text: impl Into<SharedString>,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    font_overrides: Vec<(Range<usize>, SharedString)>,
    links: Vec<LinkRange>,
    mark: Hsla,
    on_open_link: F,
) -> impl IntoElement
where
    F: Fn(String, &mut Window, &mut App) + 'static,
{
    let owner = owner.into();
    let key = key.into();
    let text = text.into();

    let marked = SELECTION.with_borrow_mut(|sel| match sel {
        Some(sel) if sel.key == key => {
            sel.text = text.clone();
            Some(sel.range())
        }
        _ => None,
    });

    let merged =
        merge_selection_highlights(&text, &highlights, marked.filter(|r| !r.is_empty()), mark);

    let mut styled = StyledText::new(text.clone());
    if !merged.is_empty() {
        styled = styled.with_highlights(merged);
    }
    if !font_overrides.is_empty() {
        styled = styled.with_font_family_overrides(font_overrides);
    }
    let layout = styled.layout().clone();

    let hovering_link =
        HOVERED_LINK.with_borrow(|hovered| hovered.as_ref().is_some_and(|h| h.key == key));

    let fresh = layout.clone();
    let fresh_key = key.clone();
    let links_rc = Rc::new(links);
    let has_links = !links_rc.is_empty();

    let down_layout = layout.clone();
    let down_owner = owner.clone();
    let down_key = key.clone();
    let down_text = text.clone();
    let down_links = Rc::clone(&links_rc);

    let mut el = div()
        // Laid out now: a drag or link hit-test may read this layout from here on.
        .on_children_prepainted(move |_, _, _| {
            SELECTION.with_borrow_mut(|sel| {
                if let Some(sel) = sel.as_mut().filter(|s| s.key == fresh_key) {
                    sel.layout = fresh.clone();
                }
            });
        })
        .id(ElementId::Name(SharedString::from(format!("select-{key}"))))
        .role(gpui::Role::Label)
        .aria_value(text.clone())
        .cursor(if hovering_link {
            CursorStyle::PointingHand
        } else {
            CursorStyle::IBeam
        })
        .on_mouse_down(
            MouseButton::Left,
            move |event: &MouseDownEvent, window, cx| {
                let at = index_at(&down_layout, event.position);
                let pressed_link = if event.click_count == 1 {
                    link_at(&down_links, &down_layout, event.position)
                } else {
                    None
                };
                let (anchor, head) = match event.click_count {
                    2 => word_around(&down_text, at),
                    n if n >= 3 => (0, down_text.len()),
                    _ => (at, at),
                };
                SELECTION.set(Some(Selection {
                    owner: down_owner.clone(),
                    key: down_key.clone(),
                    text: down_text.clone(),
                    layout: down_layout.clone(),
                    anchor,
                    head,
                    dragging: event.click_count < 2,
                    pressed_link,
                }));
                cx.stop_propagation();
                window.refresh();
            },
        );

    if has_links {
        let up_layout = layout.clone();
        let up_key = key.clone();
        let up_links = Rc::clone(&links_rc);

        let move_layout = layout.clone();
        let move_key = key.clone();
        let move_links = Rc::clone(&links_rc);

        el = el
            .on_mouse_up(
                MouseButton::Left,
                move |event: &MouseUpEvent, window, cx| {
                    let target = SELECTION.with_borrow_mut(|sel| {
                        let sel = sel.as_mut()?;
                        sel.dragging = false;
                        if sel.key != up_key {
                            return None;
                        }
                        let down_idx = sel.pressed_link.take()?;
                        if !sel.range().is_empty() {
                            return None;
                        }
                        let up_idx = link_at(&up_links, &up_layout, event.position)?;
                        (up_idx == down_idx).then(|| up_links[down_idx].target.clone())
                    });
                    if let Some(url) = target {
                        cx.stop_propagation();
                        on_open_link(url, window, cx);
                    }
                },
            )
            .on_mouse_move(move |event: &MouseMoveEvent, window, _| {
                let over = link_at(&move_links, &move_layout, event.position);
                let changed =
                    HOVERED_LINK.with_borrow_mut(|hovered| match (hovered.as_ref(), over) {
                        (Some(cur), Some(idx)) if cur.key == move_key && cur.link_idx == idx => {
                            false
                        }
                        (None, None) => false,
                        (Some(cur), None) if cur.key != move_key => false,
                        (_, Some(idx)) => {
                            *hovered = Some(HoveredLink {
                                key: move_key.clone(),
                                link_idx: idx,
                            });
                            true
                        }
                        (_, None) => {
                            *hovered = None;
                            true
                        }
                    });
                if changed {
                    window.refresh();
                }
            });
    }

    el.child(styled)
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
        if sel.anchor != sel.head {
            sel.pressed_link = None;
        }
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

/// The selected words when they lie inside the message named `owner` (or block `owner`).
pub fn selected_in(owner: &str) -> Option<String> {
    SELECTION
        .with_borrow(|sel| {
            sel.as_ref()
                .is_some_and(|s| s.owner.as_ref() == owner || s.key.as_ref() == owner)
        })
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

/// Returns the link index directly under `position` (requires an exact hit, not nearest edge).
fn link_at(links: &[LinkRange], layout: &TextLayout, position: Point<Pixels>) -> Option<usize> {
    let idx = layout.index_for_position(position).ok()?;
    links.iter().position(|link| link.range.contains(&idx))
}

/// Merges sorted, non-overlapping base `highlights` with an optional active `selection` range,
/// preserving every base style and keeping every resulting sub-range sorted, non-overlapping,
/// and aligned to UTF-8 character boundaries.
pub(crate) fn merge_selection_highlights(
    text: &str,
    base: &[(Range<usize>, HighlightStyle)],
    selection: Option<Range<usize>>,
    mark: Hsla,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let Some(sel) = selection.filter(|r| !r.is_empty()) else {
        return base.to_vec();
    };
    let sel_start = char_floor(text, sel.start);
    let sel_end = char_floor(text, sel.end);
    if sel_start >= sel_end {
        return base.to_vec();
    }

    let mut out = Vec::with_capacity(base.len() + 3);
    let mut cursor = 0usize;

    for (range, style) in base {
        let start = char_floor(text, range.start).max(cursor);
        let end = char_floor(text, range.end);
        if start >= end {
            continue;
        }

        // Unstyled gap before this base highlight may intersect the selection.
        if cursor < start {
            push_sel_overlap(&mut out, cursor..start, sel_start..sel_end, None, mark);
        }

        // Split this base highlight against the selection range so base styles (and any
        // matching font_family_overrides) stay intact inside the selection.
        let before_end = end.min(sel_start);
        if start < before_end {
            out.push((start..before_end, *style));
        }
        let overlap_start = start.max(sel_start);
        let overlap_end = end.min(sel_end);
        if overlap_start < overlap_end {
            let mut combined = *style;
            combined.background_color = Some(mark);
            out.push((overlap_start..overlap_end, combined));
        }
        let after_start = start.max(sel_end);
        if after_start < end {
            out.push((after_start..end, *style));
        }

        cursor = end;
    }

    if cursor < text.len() {
        push_sel_overlap(&mut out, cursor..text.len(), sel_start..sel_end, None, mark);
    }

    out
}

fn push_sel_overlap(
    out: &mut Vec<(Range<usize>, HighlightStyle)>,
    gap: Range<usize>,
    sel: Range<usize>,
    base: Option<HighlightStyle>,
    mark: Hsla,
) {
    let overlap_start = gap.start.max(sel.start);
    let overlap_end = gap.end.min(sel.end);
    if overlap_start < overlap_end {
        let mut style = base.unwrap_or_default();
        style.background_color = Some(mark);
        out.push((overlap_start..overlap_end, style));
    }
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
    use gpui::{FontWeight, hsla};

    #[test]
    fn a_double_click_takes_the_whole_word_or_link() {
        let text = "use https://x.com/a?b=1 now";
        assert_eq!(word_around(text, 6), (4, 23));
        assert_eq!(word_around(text, 0), (0, 3));
        assert_eq!(word_around(text, text.len()), (24, 27));
        assert_eq!(char_floor("née", 2), 1);
    }

    #[test]
    fn merging_selection_preserves_sorted_non_overlapping_base_styles() {
        let text = "Hello bold world";
        let bold = HighlightStyle {
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        };
        let mark = hsla(0.58, 0.8, 0.5, 0.3);
        let merged = merge_selection_highlights(text, &[(6..10, bold)], Some(3..13), mark);
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].0, 3..6);
        assert_eq!(merged[0].1.background_color, Some(mark));
        assert_eq!(merged[0].1.font_weight, None);
        assert_eq!(merged[1].0, 6..10);
        assert_eq!(merged[1].1.background_color, Some(mark));
        assert_eq!(merged[1].1.font_weight, Some(FontWeight::SEMIBOLD));
        assert_eq!(merged[2].0, 10..13);
        assert_eq!(merged[2].1.background_color, Some(mark));
    }

    #[test]
    fn merging_selection_splits_partial_base_span_cleanly() {
        let text = "1920×1080 out.mp4";
        let link = HighlightStyle {
            color: Some(hsla(0.6, 0.9, 0.6, 1.0)),
            ..Default::default()
        };
        let mark = hsla(0.58, 0.8, 0.5, 0.3);
        let link_start = text.find("out.mp4").unwrap();
        let merged = merge_selection_highlights(
            text,
            &[(link_start..text.len(), link)],
            Some(link_start + 1..link_start + 4),
            mark,
        );
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].0, link_start..link_start + 1);
        assert_eq!(merged[0].1.background_color, None);
        assert_eq!(merged[1].0, link_start + 1..link_start + 4);
        assert_eq!(merged[1].1.background_color, Some(mark));
        assert_eq!(merged[1].1.color, link.color);
        assert_eq!(merged[2].0, link_start + 4..text.len());
        assert_eq!(merged[2].1.background_color, None);
    }
}
