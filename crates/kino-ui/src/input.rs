//! Interactive keyboard and pointer text editing state, `KeyDownEvent` handling, selection
//! highlights, and focused caret rendering.
//!
//! Used by `KinoWorkspaceView` across every editable surface (`NewVideoPrompt`, `ChatComposer`,
//! `PaletteQuery`, `ToolSearch`, `ShareLabel`, `ShotNote`, `DecisionNote`, `ProjectsSearch`,
//! `StageNote`, `SettingsPackPath`, `SettingsExportFolder`, `SettingsFreesoundKey`,
//! `ActivityFilter`). When any field is active, the root workspace switches its GPUI key context
//! away from single-letter transport shortcuts so typing enters text cleanly, and selection,
//! caret movement, `Cmd+A`, `Cmd+C`, `Cmd+X`, and `Cmd+V` work uniformly across every field.

use gpui::{
    App, Bounds, CursorStyle, Div, Element, ElementId, GlobalElementId, HighlightStyle, Hsla,
    InspectorElementId, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent, Pixels, Point,
    Position, Stateful, StyledText, TextLayout, Window, div, prelude::*, px,
};

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::line_in_view::line_in_view;
use crate::motion::{EASE_OUT, MotionSpec, lerp, mix, motion_reduced, tween_on};
use crate::theme::{Geometry, KinoTheme};

/// How long placeholder words take to fade out on the first key and back in when emptied.
const PLACEHOLDER_FADE: Duration = Duration::from_millis(120);

/// Default selection highlight alpha, matching `select_text` usage across the app.
const SELECTION_MARK_ALPHA: f32 = 0.32;

/// Minimum height of an empty line inside a multi-line editable field so it can be clicked and
/// display a caret or selection strip cleanly.
const EMPTY_LINE_H: f32 = Geometry::TEXT_BODY * 1.35;

/// Identifies which text field currently owns keyboard input focus in `KinoWorkspaceView`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ActiveTextField {
    #[default]
    None,
    NewVideoPrompt,
    ChatComposer,
    PaletteQuery,
    ToolSearch,
    ShareLabel,
    ShotNote,
    DecisionNote,
    ProjectsSearch,
    StageNote,
    SettingsPackPath,
    SettingsExportFolder,
    SettingsFreesoundKey,
    /// The words the Activity log is narrowed to (`/`).
    ActivityFilter,
    /// Another address to film.
    FilmAddress,
}

impl ActiveTextField {
    /// Every editable text field variant (excluding `None`).
    ///
    /// Used by tests and Rule R8 to verify every field supports selection and editing.
    pub const ALL: &'static [Self] = &[
        Self::NewVideoPrompt,
        Self::ChatComposer,
        Self::PaletteQuery,
        Self::ToolSearch,
        Self::ShareLabel,
        Self::ShotNote,
        Self::DecisionNote,
        Self::ProjectsSearch,
        Self::StageNote,
        Self::SettingsPackPath,
        Self::SettingsExportFolder,
        Self::SettingsFreesoundKey,
        Self::ActivityFilter,
        Self::FilmAddress,
    ];

    /// Exhaustive helper so adding a new `ActiveTextField` variant requires adding it to `ALL`.
    #[cfg(test)]
    fn assert_all_listed(self) -> bool {
        match self {
            Self::None => true,
            Self::NewVideoPrompt
            | Self::ChatComposer
            | Self::PaletteQuery
            | Self::ToolSearch
            | Self::ShareLabel
            | Self::ShotNote
            | Self::DecisionNote
            | Self::ProjectsSearch
            | Self::StageNote
            | Self::SettingsPackPath
            | Self::SettingsExportFolder
            | Self::SettingsFreesoundKey
            | Self::ActivityFilter
            | Self::FilmAddress => Self::ALL.contains(&self),
        }
    }

    /// Returns `true` when any text input field is focused.
    pub fn is_active(self) -> bool {
        self != Self::None
    }

    /// Returns `true` when this field represents a single-line search or label input.
    pub fn is_single_line(self) -> bool {
        matches!(
            self,
            Self::PaletteQuery
                | Self::ToolSearch
                | Self::ShareLabel
                | Self::ShotNote
                | Self::ProjectsSearch
                | Self::SettingsPackPath
                | Self::SettingsExportFolder
                | Self::SettingsFreesoundKey
                | Self::ActivityFilter
                | Self::FilmAddress
        )
    }
}

/// Result of applying a GPUI `KeyDownEvent` to the currently focused text field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextKeyOutcome {
    /// Event was not consumed by text editing (for example a window shortcut or function key).
    Ignored,
    /// Buffer text changed; caller should refresh the view.
    Changed,
    /// Caret or selection changed without modifying buffer text; caller should repaint.
    SelectionChanged,
    /// User pressed Enter to submit the active text field.
    Submit(ActiveTextField),
    /// User pressed Cmd/Ctrl+Enter to submit urgently (for example urgent frame note or chat).
    SubmitUrgent(ActiveTextField),
    /// User pressed Up/Down arrow inside a list-backed query field (for example Command Palette).
    MoveList(i32),
    /// User pressed Escape to blur the active text field.
    Blur,
}

/// One laid-out paragraph inside an editable text field, mapped back to full-buffer byte offsets.
#[derive(Clone)]
struct LineLayoutEntry {
    line_start: usize,
    line_end: usize,
    layout: Option<TextLayout>,
    bounds: Option<Bounds<Pixels>>,
}

/// Active caret and selection state for the focused text field.
#[derive(Default)]
struct EditState {
    active_field: Option<ActiveTextField>,
    field_key: Option<u64>,
    last_text: String,
    anchor: usize,
    head: usize,
    dragging: bool,
    preferred_x: Option<f32>,
    layout_text: String,
    lines: Vec<LineLayoutEntry>,
}

/// Pointer press made on an editable field that was not focused yet. Promoted into `EditState`
/// on the next frame once focus arrives.
#[derive(Clone)]
struct PendingPointer {
    field_key: u64,
    text: String,
    anchor: usize,
    head: usize,
    dragging: bool,
    lines: Vec<LineLayoutEntry>,
}

impl EditState {
    fn clear(&mut self) {
        self.active_field = None;
        self.field_key = None;
        self.last_text.clear();
        self.anchor = 0;
        self.head = 0;
        self.dragging = false;
        self.preferred_x = None;
        self.layout_text.clear();
        self.lines.clear();
    }

    fn sync_text(&mut self, buffer: &str) {
        if self.last_text != buffer {
            let end = buffer.len();
            self.last_text.clear();
            self.last_text.push_str(buffer);
            self.anchor = end;
            self.head = end;
            self.preferred_x = None;
            self.dragging = false;
            self.layout_text.clear();
            self.lines.clear();
        } else {
            self.anchor = char_floor(buffer, self.anchor);
            self.head = char_floor(buffer, self.head);
        }
    }

    fn sync_field(&mut self, field: ActiveTextField, buffer: &str) {
        if self.active_field != Some(field) {
            self.active_field = Some(field);
            self.field_key = None;
            let end = buffer.len();
            self.last_text.clear();
            self.last_text.push_str(buffer);
            self.anchor = end;
            self.head = end;
            self.dragging = false;
            self.preferred_x = None;
            self.layout_text.clear();
            self.lines.clear();
        } else {
            self.sync_text(buffer);
        }
    }

    fn range(&self, buffer: &str) -> Range<usize> {
        let a = char_floor(buffer, self.anchor);
        let b = char_floor(buffer, self.head);
        a.min(b)..a.max(b)
    }

    fn set_collapsed(&mut self, at: usize) {
        self.anchor = at;
        self.head = at;
    }

    fn set_selection(&mut self, anchor: usize, head: usize) {
        self.anchor = anchor;
        self.head = head;
    }

    fn replace_range(&mut self, buffer: &mut String, range: Range<usize>, replacement: &str) {
        let start = char_floor(buffer, range.start);
        let end = char_floor(buffer, range.end);
        let (start, end) = (start.min(end), start.max(end));
        buffer.replace_range(start..end, replacement);
        let caret = start + replacement.len();
        self.anchor = caret;
        self.head = caret;
        self.preferred_x = None;
        self.last_text.clear();
        self.last_text.push_str(buffer);
        self.layout_text.clear();
        self.lines.clear();
    }

    fn live_lines(&self, buffer: &str) -> Option<&[LineLayoutEntry]> {
        (!self.lines.is_empty() && self.layout_text == buffer).then_some(self.lines.as_slice())
    }
}

thread_local! {
    static EDIT_STATE: RefCell<EditState> = RefCell::new(EditState::default());
    static PENDING_POINTER: RefCell<Option<PendingPointer>> = const { RefCell::new(None) };
}

/// Notifies the input subsystem when focus changes to `field` (or blurs when `None`).
pub fn focus_changed(field: ActiveTextField) {
    EDIT_STATE.with_borrow_mut(|state| {
        if field == ActiveTextField::None {
            state.clear();
            PENDING_POINTER.set(None);
        } else if state.active_field != Some(field) {
            state.active_field = Some(field);
            state.field_key = None;
            state.dragging = false;
            state.preferred_x = None;
            state.layout_text.clear();
            state.lines.clear();
            // Do not wipe `last_text`/`anchor`/`head` here; `PENDING_POINTER` promotes on render
            // if a pointer click caused this focus change.
            state.last_text.clear();
        }
    });
}

/// Selects all text in `field`. Returns `true` when the selection changed or text is non-empty.
pub fn select_all(field: ActiveTextField, buffer: &str) -> bool {
    if field == ActiveTextField::None {
        return false;
    }
    EDIT_STATE.with_borrow_mut(|state| {
        state.sync_field(field, buffer);
        let changed = state.anchor != 0 || state.head != buffer.len();
        state.set_selection(0, buffer.len());
        state.preferred_x = None;
        state.dragging = false;
        changed || !buffer.is_empty()
    })
}

/// Returns the currently selected byte range in `field`, or `None` when no range is selected.
pub fn selection_range(field: ActiveTextField, buffer: &str) -> Option<Range<usize>> {
    if field == ActiveTextField::None {
        return None;
    }
    EDIT_STATE.with_borrow_mut(|state| {
        state.sync_field(field, buffer);
        let range = state.range(buffer);
        (!range.is_empty()).then_some(range)
    })
}

/// Returns the currently selected substring in `field`, or `None` when nothing is selected.
pub fn selected_text(field: ActiveTextField, buffer: &str) -> Option<String> {
    let range = selection_range(field, buffer)?;
    Some(buffer[range].to_string())
}

/// Returns the current caret byte position in `field`.
pub fn caret_pos(field: ActiveTextField, buffer: &str) -> usize {
    if field == ActiveTextField::None {
        return buffer.len();
    }
    EDIT_STATE.with_borrow_mut(|state| {
        state.sync_field(field, buffer);
        char_floor(buffer, state.head)
    })
}

/// Returns `true` when the focused field's caret sits at the end of a buffer of length `len`.
pub fn caret_at_end(len: usize) -> bool {
    EDIT_STATE.with_borrow(|state| state.head >= len && state.anchor >= len)
}

/// Removes and returns the selected text in `field`. Returns `None` when nothing is selected.
pub fn cut_selected(field: ActiveTextField, buffer: &mut String) -> Option<String> {
    if field == ActiveTextField::None {
        return None;
    }
    EDIT_STATE.with_borrow_mut(|state| {
        state.sync_field(field, buffer);
        let range = state.range(buffer);
        if range.is_empty() {
            return None;
        }
        let cut = buffer[range.clone()].to_string();
        state.replace_range(buffer, range, "");
        Some(cut)
    })
}

/// Pastes `raw` into `field` at the caret, replacing any active selection.
pub fn paste_into(field: ActiveTextField, buffer: &mut String, raw: &str) -> bool {
    if field == ActiveTextField::None {
        return false;
    }
    let cleaned = sanitize_pasted_text(raw, field.is_single_line());
    if cleaned.is_empty() {
        return false;
    }
    EDIT_STATE.with_borrow_mut(|state| {
        state.sync_field(field, buffer);
        let range = state.range(buffer);
        state.replace_range(buffer, range, &cleaned);
        true
    })
}

/// Extends an active pointer selection drag toward `position`. Returns `true` when the selection
/// moved and the window should repaint.
pub fn drag_to(position: Point<Pixels>, pressed: bool) -> bool {
    let moved_pending = PENDING_POINTER.with_borrow_mut(|slot| {
        let Some(pending) = slot.as_mut().filter(|p| p.dragging) else {
            return false;
        };
        if !pressed {
            pending.dragging = false;
            return false;
        }
        let head = index_in_lines(&pending.lines, &pending.text, position);
        let changed = head != pending.head;
        pending.head = head;
        changed
    });
    if moved_pending {
        return true;
    }
    EDIT_STATE.with_borrow_mut(|state| {
        if !state.dragging {
            return false;
        }
        if !pressed {
            state.dragging = false;
            return false;
        }
        let head = index_in_lines(&state.lines, &state.layout_text, position);
        let changed = head != state.head;
        state.head = head;
        state.preferred_x = None;
        changed
    })
}

/// Ends any active pointer selection drag.
pub fn stop_drag() {
    PENDING_POINTER.with_borrow_mut(|slot| {
        if let Some(pending) = slot.as_mut() {
            pending.dragging = false;
        }
    });
    EDIT_STATE.with_borrow_mut(|state| {
        state.dragging = false;
    });
}

/// Applies a GPUI `KeyDownEvent` to `buffer` when `field` is active.
///
/// Handles:
/// - Printable Unicode input via `event.keystroke.key_char` (with `space` fallback), replacing any
///   active selection at the caret
/// - `Cmd+A` / `Ctrl+A` (select all)
/// - Caret movement: `Left`, `Right`, `Up`, `Down`, `Home`, `End`, `Alt+Left/Right` (word),
///   `Cmd+Left/Right` (line), `Cmd+Up/Down` (start/end), with `Shift` to extend selection
/// - `Backspace` / `Delete` (selection delete, scalar, `Alt` word, `Cmd` line/all)
/// - `Cmd+V` / `Ctrl+V` clipboard paste (replaces selection)
/// - `Enter` / `Return` submission (or newline when `Shift` is held on multi-line fields)
/// - `Escape` blur
pub fn apply_key_down(
    field: ActiveTextField,
    buffer: &mut String,
    event: &KeyDownEvent,
    clipboard_text: Option<&str>,
) -> TextKeyOutcome {
    if field == ActiveTextField::None {
        return TextKeyOutcome::Ignored;
    }

    let ks = &event.keystroke;
    let key = ks.key.as_str();
    let cmd = ks.modifiers.platform || ks.modifiers.control;
    let shift = ks.modifiers.shift;
    let alt = ks.modifiers.alt;

    if key.eq_ignore_ascii_case("escape") {
        return TextKeyOutcome::Blur;
    }

    if cmd && key.eq_ignore_ascii_case("a") && !shift && !alt {
        select_all(field, buffer);
        return TextKeyOutcome::SelectionChanged;
    }

    if key.eq_ignore_ascii_case("enter") || key.eq_ignore_ascii_case("return") {
        if cmd && !field.is_single_line() {
            return TextKeyOutcome::SubmitUrgent(field);
        }
        if shift && !field.is_single_line() {
            EDIT_STATE.with_borrow_mut(|state| {
                state.sync_field(field, buffer);
                let range = state.range(buffer);
                state.replace_range(buffer, range, "\n");
            });
            return TextKeyOutcome::Changed;
        }
        return TextKeyOutcome::Submit(field);
    }

    if field == ActiveTextField::PaletteQuery && !shift && !cmd && !alt {
        if key.eq_ignore_ascii_case("up") {
            return TextKeyOutcome::MoveList(-1);
        }
        if key.eq_ignore_ascii_case("down") {
            return TextKeyOutcome::MoveList(1);
        }
    }

    // Horizontal and vertical caret navigation / selection extension.
    if key.eq_ignore_ascii_case("left")
        || key.eq_ignore_ascii_case("right")
        || key.eq_ignore_ascii_case("up")
        || key.eq_ignore_ascii_case("down")
        || key.eq_ignore_ascii_case("home")
        || key.eq_ignore_ascii_case("end")
    {
        return EDIT_STATE.with_borrow_mut(|state| {
            state.sync_field(field, buffer);
            let sel = state.range(buffer);
            let caret = char_floor(buffer, state.head);
            let single_line = field.is_single_line();
            let old_anchor = state.anchor;
            let old_head = state.head;

            let (next_head, keep_pref_x) = if key.eq_ignore_ascii_case("left") {
                if !shift && !cmd && !alt && !sel.is_empty() {
                    (sel.start, false)
                } else if cmd {
                    (visual_or_logical_line_start(state, buffer, caret), false)
                } else if alt {
                    (prev_word_boundary(buffer, caret), false)
                } else {
                    (prev_char_boundary(buffer, caret), false)
                }
            } else if key.eq_ignore_ascii_case("right") {
                if !shift && !cmd && !alt && !sel.is_empty() {
                    (sel.end, false)
                } else if cmd {
                    (visual_or_logical_line_end(state, buffer, caret), false)
                } else if alt {
                    (next_word_boundary(buffer, caret), false)
                } else {
                    (next_char_boundary(buffer, caret), false)
                }
            } else if key.eq_ignore_ascii_case("home") {
                if cmd || single_line {
                    (0, false)
                } else {
                    (visual_or_logical_line_start(state, buffer, caret), false)
                }
            } else if key.eq_ignore_ascii_case("end") {
                if cmd || single_line {
                    (buffer.len(), false)
                } else {
                    (visual_or_logical_line_end(state, buffer, caret), false)
                }
            } else if key.eq_ignore_ascii_case("up") {
                if cmd || single_line {
                    (0, false)
                } else {
                    let (target, pref_x) = move_vertical(state, buffer, caret, -1);
                    state.preferred_x = pref_x;
                    (target, true)
                }
            } else if cmd || single_line {
                (buffer.len(), false)
            } else {
                let (target, pref_x) = move_vertical(state, buffer, caret, 1);
                state.preferred_x = pref_x;
                (target, true)
            };

            if !keep_pref_x {
                state.preferred_x = None;
            }
            if shift {
                state.head = next_head;
            } else {
                state.set_collapsed(next_head);
            }
            state.dragging = false;
            let _ = (old_anchor, old_head);
            TextKeyOutcome::SelectionChanged
        });
    }

    if key.eq_ignore_ascii_case("backspace") {
        return EDIT_STATE.with_borrow_mut(|state| {
            state.sync_field(field, buffer);
            let sel = state.range(buffer);
            if !sel.is_empty() {
                state.replace_range(buffer, sel, "");
                return TextKeyOutcome::Changed;
            }
            let caret = char_floor(buffer, state.head);
            if caret == 0 {
                return TextKeyOutcome::Changed;
            }
            let start = if cmd {
                if field.is_single_line() {
                    0
                } else {
                    let ls = logical_line_start(buffer, caret);
                    if ls == caret {
                        prev_char_boundary(buffer, caret)
                    } else {
                        ls
                    }
                }
            } else if alt {
                prev_word_boundary(buffer, caret)
            } else {
                prev_char_boundary(buffer, caret)
            };
            state.replace_range(buffer, start..caret, "");
            TextKeyOutcome::Changed
        });
    }

    if key.eq_ignore_ascii_case("delete") || key.eq_ignore_ascii_case("forwarddelete") {
        return EDIT_STATE.with_borrow_mut(|state| {
            state.sync_field(field, buffer);
            let sel = state.range(buffer);
            if !sel.is_empty() {
                state.replace_range(buffer, sel, "");
                return TextKeyOutcome::Changed;
            }
            let caret = char_floor(buffer, state.head);
            if caret >= buffer.len() {
                return TextKeyOutcome::Changed;
            }
            let end = if cmd {
                if field.is_single_line() {
                    buffer.len()
                } else {
                    let le = logical_line_end(buffer, caret);
                    if le == caret {
                        next_char_boundary(buffer, caret)
                    } else {
                        le
                    }
                }
            } else if alt {
                next_word_boundary(buffer, caret)
            } else {
                next_char_boundary(buffer, caret)
            };
            state.replace_range(buffer, caret..end, "");
            TextKeyOutcome::Changed
        });
    }

    if cmd && key.eq_ignore_ascii_case("v") {
        if let Some(pasted) = clipboard_text {
            let cleaned = sanitize_pasted_text(pasted, field.is_single_line());
            if !cleaned.is_empty() {
                EDIT_STATE.with_borrow_mut(|state| {
                    state.sync_field(field, buffer);
                    let range = state.range(buffer);
                    state.replace_range(buffer, range, &cleaned);
                });
            }
        }
        return TextKeyOutcome::Changed;
    }

    // Do not swallow Cmd/Ctrl shortcuts (e.g. Cmd+C, Cmd+X, Cmd+K, Cmd+Shift+T, Cmd+Z, Cmd+,).
    if cmd {
        return TextKeyOutcome::Ignored;
    }

    if let Some(key_char) = &ks.key_char {
        let filtered: String = key_char.chars().filter(|ch| !ch.is_control()).collect();
        if !filtered.is_empty() {
            EDIT_STATE.with_borrow_mut(|state| {
                state.sync_field(field, buffer);
                let range = state.range(buffer);
                state.replace_range(buffer, range, &filtered);
            });
            return TextKeyOutcome::Changed;
        }
    }

    if key.eq_ignore_ascii_case("space") {
        EDIT_STATE.with_borrow_mut(|state| {
            state.sync_field(field, buffer);
            let range = state.range(buffer);
            state.replace_range(buffer, range, " ");
        });
        return TextKeyOutcome::Changed;
    }

    TextKeyOutcome::Ignored
}

pub(crate) fn sanitize_pasted_text(raw: &str, single_line: bool) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    if single_line {
        normalized
            .chars()
            .map(|ch| if ch == '\n' || ch == '\t' { ' ' } else { ch })
            .filter(|ch| !ch.is_control())
            .collect()
    } else {
        normalized
            .chars()
            .filter(|ch| !ch.is_control() || *ch == '\n' || *ch == '\t')
            .collect()
    }
}

fn char_floor(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn prev_char_boundary(text: &str, at: usize) -> usize {
    let at = char_floor(text, at);
    if at == 0 {
        return 0;
    }
    text[..at].char_indices().last().map_or(0, |(idx, _)| idx)
}

fn next_char_boundary(text: &str, at: usize) -> usize {
    let at = char_floor(text, at);
    if at >= text.len() {
        return text.len();
    }
    text[at..]
        .chars()
        .next()
        .map_or(text.len(), |ch| at + ch.len_utf8())
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn prev_word_boundary(text: &str, at: usize) -> usize {
    let mut idx = char_floor(text, at);
    while idx > 0 {
        let prev = prev_char_boundary(text, idx);
        let ch = text[prev..idx].chars().next().unwrap_or(' ');
        if !ch.is_whitespace() {
            break;
        }
        idx = prev;
    }
    if idx == 0 {
        return 0;
    }
    let last_start = prev_char_boundary(text, idx);
    let last_ch = text[last_start..idx].chars().next().unwrap_or(' ');
    let want_word = is_word_char(last_ch);
    idx = last_start;
    while idx > 0 {
        let prev = prev_char_boundary(text, idx);
        let ch = text[prev..idx].chars().next().unwrap_or(' ');
        if ch.is_whitespace() || is_word_char(ch) != want_word {
            break;
        }
        idx = prev;
    }
    idx
}

fn next_word_boundary(text: &str, at: usize) -> usize {
    let mut idx = char_floor(text, at);
    while idx < text.len() {
        let ch = text[idx..].chars().next().unwrap_or(' ');
        if !ch.is_whitespace() {
            break;
        }
        idx += ch.len_utf8();
    }
    if idx >= text.len() {
        return text.len();
    }
    let first_ch = text[idx..].chars().next().unwrap_or(' ');
    let want_word = is_word_char(first_ch);
    while idx < text.len() {
        let ch = text[idx..].chars().next().unwrap_or(' ');
        if ch.is_whitespace() || is_word_char(ch) != want_word {
            break;
        }
        idx += ch.len_utf8();
    }
    idx
}

fn word_around(text: &str, at: usize) -> (usize, usize) {
    let at = char_floor(text, at);
    if text.is_empty() {
        return (0, 0);
    }
    let sample_at = if at >= text.len() {
        prev_char_boundary(text, at)
    } else {
        at
    };
    let ch = text[sample_at..].chars().next().unwrap_or(' ');
    let same_class = |c: char| {
        if ch.is_whitespace() {
            c.is_whitespace()
        } else if is_word_char(ch) {
            is_word_char(c)
        } else {
            !c.is_whitespace() && !is_word_char(c)
        }
    };
    let start = text[..sample_at]
        .char_indices()
        .rev()
        .find(|&(_, c)| !same_class(c))
        .map_or(0, |(i, c)| i + c.len_utf8());
    let end = text[sample_at..]
        .char_indices()
        .find(|&(_, c)| !same_class(c))
        .map_or(text.len(), |(i, _)| sample_at + i);
    (start, end)
}

fn logical_line_start(text: &str, at: usize) -> usize {
    let at = char_floor(text, at);
    text[..at].rfind('\n').map_or(0, |idx| idx + 1)
}

fn logical_line_end(text: &str, at: usize) -> usize {
    let at = char_floor(text, at);
    text[at..].find('\n').map_or(text.len(), |off| at + off)
}

fn visual_or_logical_line_start(state: &EditState, buffer: &str, caret: usize) -> usize {
    if let Some(lines) = state.live_lines(buffer)
        && let Some(entry) = lines
            .iter()
            .find(|e| caret >= e.line_start && caret <= e.line_end)
        && let Some(layout) = &entry.layout
        && let Some(pos) = layout.position_for_index(caret - entry.line_start)
    {
        let probe = gpui::point(layout.bounds().left(), pos.y + layout.line_height() * 0.5);
        let local = index_at(layout, probe);
        return entry.line_start + local;
    }
    logical_line_start(buffer, caret)
}

fn visual_or_logical_line_end(state: &EditState, buffer: &str, caret: usize) -> usize {
    if let Some(lines) = state.live_lines(buffer)
        && let Some(entry) = lines
            .iter()
            .find(|e| caret >= e.line_start && caret <= e.line_end)
        && let Some(layout) = &entry.layout
        && let Some(pos) = layout.position_for_index(caret - entry.line_start)
    {
        let probe = gpui::point(layout.bounds().right(), pos.y + layout.line_height() * 0.5);
        let local = index_at(layout, probe);
        return entry.line_start + local;
    }
    logical_line_end(buffer, caret)
}

fn move_vertical(state: &EditState, buffer: &str, caret: usize, dir: i32) -> (usize, Option<f32>) {
    if let Some(lines) = state.live_lines(buffer)
        && let Some((entry_idx, entry)) = lines
            .iter()
            .enumerate()
            .find(|(_, e)| caret >= e.line_start && caret <= e.line_end)
    {
        let current_x = match &entry.layout {
            Some(layout) => layout
                .position_for_index(caret - entry.line_start)
                .map(|p| f32::from(p.x)),
            None => entry.bounds.map(|b| f32::from(b.left())),
        };
        let target_x = state.preferred_x.or(current_x).unwrap_or(0.0);

        if let Some(layout) = &entry.layout
            && let Some(pos) = layout.position_for_index(caret - entry.line_start)
        {
            let lh = f32::from(layout.line_height()).max(1.0);
            let bounds = layout.bounds();
            let probe_y = if dir < 0 {
                f32::from(pos.y) - lh * 0.5
            } else {
                f32::from(pos.y) + lh * 1.5
            };
            if probe_y >= f32::from(bounds.top()) && probe_y <= f32::from(bounds.bottom()) {
                let local = index_at(layout, gpui::point(px(target_x), px(probe_y)));
                return (entry.line_start + local, Some(target_x));
            }
        }

        let next_idx = if dir < 0 {
            entry_idx.checked_sub(1)
        } else {
            (entry_idx + 1 < lines.len()).then_some(entry_idx + 1)
        };
        return match next_idx {
            Some(idx) => {
                let next = &lines[idx];
                let target = match &next.layout {
                    Some(layout) => {
                        let lh = f32::from(layout.line_height()).max(1.0);
                        let bounds = layout.bounds();
                        let probe_y = if dir < 0 {
                            f32::from(bounds.bottom()) - lh * 0.5
                        } else {
                            f32::from(bounds.top()) + lh * 0.5
                        };
                        next.line_start + index_at(layout, gpui::point(px(target_x), px(probe_y)))
                    }
                    None => next.line_start,
                };
                (target, Some(target_x))
            }
            None => (if dir < 0 { 0 } else { buffer.len() }, Some(target_x)),
        };
    }

    // Pure logical-line fallback when no layout has been painted yet.
    let ls = logical_line_start(buffer, caret);
    let le = logical_line_end(buffer, caret);
    let col = buffer[ls..caret].chars().count();
    if dir < 0 {
        if ls == 0 {
            return (0, None);
        }
        let prev_end = ls - 1;
        let prev_start = logical_line_start(buffer, prev_end);
        let byte_off = byte_offset_for_chars(&buffer[prev_start..prev_end], col);
        (prev_start + byte_off, None)
    } else {
        if le >= buffer.len() {
            return (buffer.len(), None);
        }
        let next_start = le + 1;
        let next_end = logical_line_end(buffer, next_start);
        let byte_off = byte_offset_for_chars(&buffer[next_start..next_end], col);
        (next_start + byte_off, None)
    }
}

fn byte_offset_for_chars(line: &str, col: usize) -> usize {
    line.char_indices()
        .nth(col)
        .map_or(line.len(), |(idx, _)| idx)
}

fn index_at(layout: &TextLayout, position: Point<Pixels>) -> usize {
    layout
        .index_for_position(position)
        .unwrap_or_else(|nearest| nearest)
}

fn index_in_lines(lines: &[LineLayoutEntry], full_text: &str, position: Point<Pixels>) -> usize {
    let Some(first) = lines.first() else {
        return 0;
    };
    let line_bounds = |entry: &LineLayoutEntry| {
        entry
            .layout
            .as_ref()
            .map(TextLayout::bounds)
            .or(entry.bounds)
    };
    if let Some(b) = line_bounds(first)
        && position.y < b.top()
    {
        return 0;
    }
    if let Some(last) = lines.last()
        && let Some(b) = line_bounds(last)
        && position.y > b.bottom()
    {
        return full_text.len();
    }

    let mut best: Option<(f32, &LineLayoutEntry)> = None;
    for entry in lines {
        let Some(b) = line_bounds(entry) else {
            continue;
        };
        if position.y >= b.top() && position.y <= b.bottom() {
            return match &entry.layout {
                Some(layout) => entry.line_start + index_at(layout, position),
                None => entry.line_start,
            };
        }
        let dist = if position.y < b.top() {
            f32::from(b.top() - position.y)
        } else {
            f32::from(position.y - b.bottom())
        };
        if best.is_none_or(|(d, _)| dist < d) {
            best = Some((dist, entry));
        }
    }

    match best {
        Some((_, entry)) => match &entry.layout {
            Some(layout) => entry.line_start + index_at(layout, position),
            None => entry.line_start,
        },
        None => full_text.len(),
    }
}

/// Returns the crisp `theme.accent` border color when focused, or `theme.line` when blurred.
pub fn input_border_color(focused: bool, theme: &KinoTheme) -> Hsla {
    if focused { theme.accent } else { theme.line }
}

/// The border color part of the way from blurred (`t` = 0) to focused (`t` = 1), for a focus
/// ring eased with `tween_on`.
pub fn input_border_color_at(t: f32, theme: &KinoTheme) -> Hsla {
    mix(theme.line, theme.accent, t)
}

/// How long a focus ring takes to light up or go out.
pub const FOCUS_RING: Duration = MotionSpec::STATE_TONE;

/// Renders a crisp steady `1.5px` vertical caret in `theme.accent`.
pub fn text_caret(theme: &KinoTheme) -> Div {
    div()
        .w(px(1.5))
        .h(px(16.0))
        .flex_shrink_0()
        .bg(theme.accent)
}

/// How the caret looks over time: it fades in on focus, stays solid while the person types,
/// pulses softly for a few seconds after the last key and then stays solid.
pub struct CaretPulse;

impl CaretPulse {
    pub const FADE_IN: Duration = Duration::from_millis(120);
    /// Solid time at the start of each cycle (also right after a key).
    pub const HOLD_LIT: Duration = Duration::from_millis(450);
    pub const FADE: Duration = Duration::from_millis(200);
    pub const HOLD_DIM: Duration = Duration::from_millis(250);
    /// Lowest opacity of a pulse.
    pub const LOW: f32 = 0.25;
    /// Cycles after the last key; 7 of 1.1 s stop the pulse before 8 s.
    pub const CYCLES: u32 = 7;

    pub fn cycle() -> Duration {
        Self::HOLD_LIT + Self::FADE + Self::HOLD_DIM + Self::FADE
    }
}

/// What the caret needs next: frames now, one wake-up later, or nothing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CaretWake {
    Frame,
    After(Duration),
    Never,
}

/// The caret's opacity `since_focus` after focus and `since_typed` after the last key (or the
/// focus), and what it needs next.
pub fn caret_pulse(since_focus: Duration, since_typed: Duration) -> (f32, CaretWake) {
    if since_focus < CaretPulse::FADE_IN {
        let raw = since_focus.as_secs_f32() / CaretPulse::FADE_IN.as_secs_f32();
        return (EASE_OUT.sample(raw), CaretWake::Frame);
    }
    let cycle = CaretPulse::cycle();
    if since_typed >= cycle * CaretPulse::CYCLES {
        return (1.0, CaretWake::Never);
    }
    let cycle_ns = cycle.as_nanos();
    let phase = Duration::from_nanos((since_typed.as_nanos() % cycle_ns) as u64);
    let down_at = CaretPulse::HOLD_LIT;
    let dim_at = down_at + CaretPulse::FADE;
    let up_at = dim_at + CaretPulse::HOLD_DIM;
    let fade = |from: Duration| {
        let raw = (phase - from).as_secs_f32() / CaretPulse::FADE.as_secs_f32();
        EASE_OUT.sample(raw)
    };
    if phase < down_at {
        (1.0, CaretWake::After(down_at - phase))
    } else if phase < dim_at {
        (lerp(1.0, CaretPulse::LOW, fade(down_at)), CaretWake::Frame)
    } else if phase < up_at {
        (CaretPulse::LOW, CaretWake::After(up_at - phase))
    } else {
        (lerp(CaretPulse::LOW, 1.0, fade(up_at)), CaretWake::Frame)
    }
}

/// When the caret appeared, when the text/caret last changed, and the one wake-up it has asked
/// for.
#[derive(Clone, Copy)]
struct CaretState {
    focused_at: Instant,
    typed_at: Instant,
    text_key: u64,
    wake_at: Option<Instant>,
}

/// A caret that fades in on focus and then pulses softly. It is drawn in its own small box, or,
/// when `after` is set, right at a byte position of a text that may wrap over several lines
/// (then add it to the same parent as the text, after it).
struct PulseCaret {
    id: ElementId,
    text_key: u64,
    color: Hsla,
    after: Option<(TextLayout, usize)>,
}

fn pulse_caret(id: ElementId, text_key: u64, theme: &KinoTheme) -> PulseCaret {
    PulseCaret {
        id,
        text_key,
        color: theme.accent,
        after: None,
    }
}

impl Element for PulseCaret {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = if self.after.is_some() {
            gpui::Style {
                position: Position::Absolute,
                ..Default::default()
            }
        } else {
            gpui::Style {
                size: gpui::size(px(1.5).into(), px(16.0).into()),
                flex_shrink: 0.0,
                ..Default::default()
            }
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let caret_h = px(16.0);
        let caret_bounds = match &self.after {
            Some((layout, index)) => {
                let Some(end) = layout.position_for_index(*index) else {
                    return;
                };
                let line_h = layout.line_height();
                let x_off = if *index == 0 { px(-0.5) } else { px(0.5) };
                Bounds {
                    origin: gpui::point(end.x + x_off, end.y + (line_h - caret_h) * 0.5),
                    size: gpui::size(px(1.5), caret_h),
                }
            }
            None => bounds,
        };
        let opacity = match global_id {
            Some(global_id) if !motion_reduced(cx) => self.pulse(global_id, window, cx),
            _ => 1.0,
        };
        window.paint_quad(gpui::fill(caret_bounds, self.color.opacity(opacity)));
    }
}

impl PulseCaret {
    /// Updates the caret's clock and returns its opacity now. Asks for frames only during a fade
    /// and keeps one timer for the next fade, so a still caret costs no frames.
    fn pulse(&self, global_id: &GlobalElementId, window: &mut Window, cx: &mut App) -> f32 {
        let now = crate::motion::now();
        let text_key = self.text_key;
        let (opacity, wake, schedule) =
            window.with_element_state(global_id, |state: Option<CaretState>, _| {
                let mut state = state.unwrap_or(CaretState {
                    focused_at: now,
                    typed_at: now,
                    text_key,
                    wake_at: None,
                });
                if state.text_key != text_key {
                    state.text_key = text_key;
                    state.typed_at = now;
                }
                let (opacity, wake) = caret_pulse(
                    now.saturating_duration_since(state.focused_at),
                    now.saturating_duration_since(state.typed_at),
                );
                let mut schedule = None;
                if let CaretWake::After(wait) = wake {
                    let due = now + wait;
                    let pending = state.wake_at.is_some_and(|at| at > now && at <= due);
                    if !pending {
                        state.wake_at = Some(due);
                        schedule = Some(wait);
                    }
                }
                ((opacity, wake, schedule), state)
            });
        if wake == CaretWake::Frame {
            window.request_animation_frame();
        }
        if let Some(wait) = schedule {
            let view = window.current_view();
            cx.spawn(async move |cx| {
                cx.background_executor().timer(wait).await;
                cx.update(|cx| cx.notify(view));
            })
            .detach();
        }
        opacity
    }
}

/// A short number that changes when the text (or caret position) changes, so the caret knows a
/// key was pressed.
fn text_key(value: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

fn caret_key(value: &str, caret: usize) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    caret.hash(&mut hasher);
    hasher.finish()
}

/// Element ids for one field's placeholder and caret, taken from its placeholder words.
fn field_ids(placeholder: &str) -> (u64, ElementId, ElementId) {
    let key = text_key(placeholder);
    (
        key,
        ElementId::from(("field-placeholder", key)),
        ElementId::from(("field-caret", key)),
    )
}

/// Resolves `(selection_range, caret_index)` for rendering a focused field, promoting any
/// matching pending pointer click/drag made right before focus settled.
fn resolve_render_selection(field_key: u64, value: &str, focused: bool) -> (Range<usize>, usize) {
    if !focused {
        return (value.len()..value.len(), value.len());
    }
    let promoted = PENDING_POINTER.with_borrow_mut(|slot| {
        if slot
            .as_ref()
            .is_some_and(|p| p.field_key == field_key && p.text == value)
        {
            slot.take()
        } else {
            None
        }
    });
    EDIT_STATE.with_borrow_mut(|state| {
        if let Some(pending) = promoted {
            state.field_key = Some(field_key);
            state.last_text.clear();
            state.last_text.push_str(value);
            state.anchor = char_floor(value, pending.anchor);
            state.head = char_floor(value, pending.head);
            state.dragging = pending.dragging;
            state.preferred_x = None;
            state.layout_text.clear();
            state.layout_text.push_str(value);
            state.lines = pending.lines;
        } else if state.field_key.is_none() {
            // `select_all` or `focus_changed` already seeded `anchor`/`head` for this focus.
            state.field_key = Some(field_key);
            state.sync_text(value);
        } else if state.field_key != Some(field_key) {
            state.field_key = Some(field_key);
            let end = value.len();
            state.last_text.clear();
            state.last_text.push_str(value);
            state.anchor = end;
            state.head = end;
            state.dragging = false;
            state.preferred_x = None;
            state.layout_text.clear();
            state.lines.clear();
        } else {
            state.sync_text(value);
        }
        (state.range(value), char_floor(value, state.head))
    })
}

/// Applies a mouse-down selection action (single click, shift-click, double-click word,
/// triple-click line/all) on either the focused field or a pending unfocused field.
#[allow(clippy::too_many_arguments)]
fn apply_pointer_down(
    field_key: u64,
    full_text: &str,
    lines: &[LineLayoutEntry],
    clicked_range: Option<(usize, usize)>,
    at: usize,
    event: &MouseDownEvent,
    focused: bool,
    single_line: bool,
) {
    crate::select_text::clear();
    let (anchor, head, dragging) = if event.click_count == 2 {
        let (a, b) = word_around(full_text, at);
        (a, b, false)
    } else if event.click_count >= 3 {
        if single_line {
            (0, full_text.len(), false)
        } else if let Some((ls, le)) = clicked_range {
            (ls, le, false)
        } else {
            (
                logical_line_start(full_text, at),
                logical_line_end(full_text, at),
                false,
            )
        }
    } else if event.modifiers.shift && focused {
        let existing_anchor = EDIT_STATE.with_borrow(|s| char_floor(full_text, s.anchor));
        (existing_anchor, at, true)
    } else {
        (at, at, true)
    };

    if focused {
        EDIT_STATE.with_borrow_mut(|state| {
            state.field_key = Some(field_key);
            state.last_text.clear();
            state.last_text.push_str(full_text);
            state.anchor = anchor;
            state.head = head;
            state.dragging = dragging;
            state.preferred_x = None;
            state.layout_text.clear();
            state.layout_text.push_str(full_text);
            state.lines = lines.to_vec();
        });
        PENDING_POINTER.set(None);
    } else {
        PENDING_POINTER.set(Some(PendingPointer {
            field_key,
            text: full_text.to_string(),
            anchor,
            head,
            dragging,
            lines: lines.to_vec(),
        }));
    }
}

/// A caret in an empty field: it sits over the start of the placeholder and takes no room, so
/// focusing the field never moves the placeholder words. The parent must be `relative()`.
fn empty_caret(caret: PulseCaret) -> Div {
    div()
        .absolute()
        .left_0()
        .top_0()
        .bottom_0()
        .flex()
        .items_center()
        .child(caret)
}

/// The placeholder words, eased out when typing starts and back in when the field empties.
/// While the field is empty they sit in the row as before; while they fade out they float over
/// the typed text from where they were, so the typed text does not move.
fn fading_placeholder(
    id: ElementId,
    placeholder: &str,
    is_empty: bool,
    color: Hsla,
    single_line: bool,
) -> impl IntoElement {
    let words = placeholder.to_string();
    tween_on(id, is_empty, move |t| {
        if t <= 0.001 && !is_empty {
            return gpui::Empty.into_any_element();
        }
        let mut words_box = div()
            .min_w(px(0.0))
            .text_color(color)
            .opacity(t)
            .child(words);
        // A field of many lines sets the size of its words itself.
        if single_line {
            words_box = words_box
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap();
        }
        if is_empty {
            return words_box.flex_1().into_any_element();
        }
        // The words stay where they stood while the field was empty (the caret never took room).
        let overlay = div().absolute().left_0().right_0().top_0();
        let overlay = if single_line {
            overlay.bottom_0().flex().items_center()
        } else {
            overlay
        };
        overlay.child(words_box.flex_1()).into_any_element()
    })
    .duration(PLACEHOLDER_FADE)
}

/// Builds a `StyledText` with a highlight covering `local_range` when non-empty.
fn styled_with_selection(text: String, local_range: Range<usize>, mark: Hsla) -> StyledText {
    let mut styled = StyledText::new(text);
    if !local_range.is_empty() {
        let style = HighlightStyle {
            background_color: Some(mark),
            ..Default::default()
        };
        styled = styled.with_highlights(vec![(local_range, style)]);
    }
    styled
}

/// Renders editable single-line text (or placeholder when empty) with selection highlights,
/// pointer selection (click, drag, double/triple-click), and a focused caret.
pub fn render_editable_line(
    value: &str,
    placeholder: &str,
    focused: bool,
    placeholder_color: Hsla,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let is_empty = value.is_empty();
    let (field_key, placeholder_id, caret_id) = field_ids(placeholder);
    let (sel_range, caret) = resolve_render_selection(field_key, value, focused);
    let picked = (sel_range.clone(), caret);
    let key = caret_key(value, caret);
    let mut row = div()
        .relative()
        .flex_1()
        .min_w(px(0.0))
        .overflow_hidden()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(1.0))
        .text_size(px(Geometry::TEXT_BODY));

    if is_empty {
        if focused {
            row = row.child(empty_caret(pulse_caret(caret_id, key, theme)));
        }
        row = row.child(fading_placeholder(
            placeholder_id,
            placeholder,
            true,
            placeholder_color,
            true,
        ));
    } else {
        let mark = theme.accent.opacity(SELECTION_MARK_ALPHA);
        let styled = styled_with_selection(value.to_string(), sel_range.clone(), mark);
        let layout = styled.layout().clone();
        // A line that is not typed in, or is picked as a whole, shows its start.
        let in_view = if focused && sel_range.len() < value.len() {
            caret
        } else {
            0
        };

        let entry = LineLayoutEntry {
            line_start: 0,
            line_end: value.len(),
            layout: Some(layout.clone()),
            bounds: None,
        };
        let fresh_lines = Rc::new(vec![entry]);
        let prepaint_lines = Rc::clone(&fresh_lines);
        let prepaint_text = value.to_string();
        let down_lines = Rc::clone(&fresh_lines);
        let down_layout = layout.clone();
        let down_text = value.to_string();

        let mut text_box = div()
            .on_children_prepainted(move |child_bounds, _, _| {
                if focused {
                    EDIT_STATE.with_borrow_mut(|state| {
                        if state.field_key == Some(field_key) {
                            let mut fresh = prepaint_lines.as_ref().clone();
                            if let (Some(entry), Some(b)) =
                                (fresh.first_mut(), child_bounds.first())
                            {
                                entry.bounds = Some(*b);
                            }
                            state.layout_text.clear();
                            state.layout_text.push_str(&prepaint_text);
                            state.lines = fresh;
                        }
                    });
                }
            })
            .id(ElementId::from(("field-text", field_key)))
            .relative()
            .flex_1()
            .min_w(px(0.0))
            .pr(px(2.0))
            .overflow_hidden()
            .whitespace_nowrap()
            .cursor(CursorStyle::IBeam)
            .text_color(theme.fg0)
            .on_mouse_down(
                MouseButton::Left,
                move |event: &MouseDownEvent, window, cx| {
                    let at = index_at(&down_layout, event.position);
                    apply_pointer_down(
                        field_key,
                        &down_text,
                        down_lines.as_slice(),
                        Some((0, down_text.len())),
                        at,
                        event,
                        focused,
                        true,
                    );
                    if focused {
                        cx.stop_propagation();
                    }
                    window.refresh();
                },
            )
            .child(line_in_view("line", layout.clone(), in_view, styled));

        if focused && sel_range.is_empty() {
            let mut caret_el = pulse_caret(caret_id, key, theme);
            caret_el.after = Some((layout, caret));
            text_box = text_box.child(caret_el);
        }

        row = row.child(text_box).child(fading_placeholder(
            placeholder_id,
            placeholder,
            false,
            placeholder_color,
            true,
        ));
    }

    let id = ElementId::from(("field", field_key));
    crate::reach::text_field(row, id, placeholder, value, focused, picked, false)
}

/// Renders editable multi-line text (wrapping lines and displaying explicit newlines) with
/// selection highlights, pointer selection (click, drag, double/triple-click), and a focused caret.
pub fn render_editable_multiline(
    value: &str,
    placeholder: &str,
    focused: bool,
    placeholder_color: Hsla,
    text_color: Hsla,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let size = Geometry::TEXT_BODY;
    let colors = (placeholder_color, text_color);
    render_editable_multiline_sized(value, placeholder, focused, size, colors, theme)
}

/// `render_editable_multiline` with words `size` points high.
pub fn render_editable_multiline_sized(
    value: &str,
    placeholder: &str,
    focused: bool,
    size: f32,
    (placeholder_color, text_color): (Hsla, Hsla),
    theme: &KinoTheme,
) -> Stateful<Div> {
    let mut col = div()
        .relative()
        .w_full()
        .text_size(px(size))
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(2.0));
    let (field_key, placeholder_id, caret_id) = field_ids(placeholder);
    let (sel_range, caret) = resolve_render_selection(field_key, value, focused);
    let key = caret_key(value, caret);
    let field = |col: Div| {
        let id = ElementId::from(("field", field_key));
        let picked = (sel_range.clone(), caret);
        crate::reach::text_field(col, id, placeholder, value, focused, picked, true)
    };

    if value.is_empty() {
        let mut row = div()
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(1.0));
        if focused {
            row = row.child(empty_caret(pulse_caret(caret_id, key, theme)));
        }
        row = row.child(fading_placeholder(
            placeholder_id,
            placeholder,
            true,
            placeholder_color,
            false,
        ));
        return field(col.child(row));
    }

    col = col.child(fading_placeholder(
        placeholder_id,
        placeholder,
        false,
        placeholder_color,
        false,
    ));

    let mark = theme.accent.opacity(SELECTION_MARK_ALPHA);
    let show_caret = focused && sel_range.is_empty();
    let mut caret_id = Some(caret_id);

    // Precompute every paragraph's full-buffer range, StyledText, and layout first so every
    // line's mouse-down handler and the prepaint hook share the exact measured TextLayout.
    struct RenderedLine<'a> {
        line_start: usize,
        line_end: usize,
        text: &'a str,
        styled_pair: Option<(StyledText, TextLayout)>,
    }
    let mut line_meta: Vec<RenderedLine<'_>> = Vec::new();
    let mut offset = 0usize;
    for line in value.split('\n') {
        let line_start = offset;
        let line_end = line_start + line.len();
        let local_start = sel_range.start.clamp(line_start, line_end) - line_start;
        let local_end = sel_range.end.clamp(line_start, line_end) - line_start;
        let styled_pair = (!line.is_empty()).then(|| {
            let styled = styled_with_selection(line.to_string(), local_start..local_end, mark);
            let layout = styled.layout().clone();
            (styled, layout)
        });
        line_meta.push(RenderedLine {
            line_start,
            line_end,
            text: line,
            styled_pair,
        });
        offset = line_end + 1;
    }

    let entries: Rc<Vec<LineLayoutEntry>> = Rc::new(
        line_meta
            .iter()
            .map(|m| LineLayoutEntry {
                line_start: m.line_start,
                line_end: m.line_end,
                layout: m.styled_pair.as_ref().map(|(_, layout)| layout.clone()),
                bounds: None,
            })
            .collect(),
    );

    let full_text = Rc::new(value.to_string());
    let prepaint_entries = Rc::clone(&entries);
    let prepaint_text = Rc::clone(&full_text);
    let mut lines_col = div()
        .on_children_prepainted(move |child_bounds, _, _| {
            if focused {
                EDIT_STATE.with_borrow_mut(|state| {
                    if state.field_key == Some(field_key) {
                        let mut fresh = prepaint_entries.as_ref().clone();
                        for (entry, b) in fresh.iter_mut().zip(child_bounds.iter()) {
                            entry.bounds = Some(*b);
                        }
                        state.layout_text.clear();
                        state.layout_text.push_str(prepaint_text.as_str());
                        state.lines = fresh;
                    }
                });
            }
        })
        .id(ElementId::from(("field-lines", field_key)))
        .relative()
        .w_full()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .cursor(CursorStyle::IBeam);

    for (idx, meta) in line_meta.into_iter().enumerate() {
        let line_start = meta.line_start;
        let line_end = meta.line_end;
        let line = meta.text;
        let styled_pair = meta.styled_pair;
        let caret_here = show_caret && caret >= line_start && caret <= line_end;
        let down_entries = Rc::clone(&entries);
        let down_text = Rc::clone(&full_text);
        let down_layout = styled_pair.as_ref().map(|(_, layout)| layout.clone());

        let mut row = div()
            .id(ElementId::from((
                "field-line",
                field_key.wrapping_add(idx as u64),
            )))
            .relative()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_row()
            .items_center()
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(
                MouseButton::Left,
                move |event: &MouseDownEvent, window, cx| {
                    let at = match &down_layout {
                        Some(layout) => line_start + index_at(layout, event.position),
                        None => line_start,
                    };
                    apply_pointer_down(
                        field_key,
                        down_text.as_str(),
                        down_entries.as_slice(),
                        Some((line_start, line_end)),
                        at,
                        event,
                        focused,
                        false,
                    );
                    if focused {
                        cx.stop_propagation();
                    }
                    window.refresh();
                },
            );

        if line.is_empty() {
            row = row.h(px(EMPTY_LINE_H * size / Geometry::TEXT_BODY));
            // Show a narrow highlight strip when an active selection crosses an empty line.
            if !sel_range.is_empty() && sel_range.start <= line_start && sel_range.end > line_end {
                row = row.child(div().w(px(8.0)).h(px(size + 2.0)).bg(mark));
            }
            if let Some(id) = caret_here.then(|| caret_id.take()).flatten() {
                row = row.child(pulse_caret(id, key, theme));
            }
        } else if let Some((styled, layout)) = styled_pair {
            row = row.child(
                div()
                    .w_full()
                    .min_w(px(0.0))
                    .text_size(px(size))
                    .text_color(text_color)
                    .child(styled),
            );
            if let Some(id) = caret_here.then(|| caret_id.take()).flatten() {
                let mut caret_el = pulse_caret(id, key, theme);
                caret_el.after = Some((layout, caret - line_start));
                row = row.child(caret_el);
            }
        }
        lines_col = lines_col.child(row);
    }

    field(col.child(lines_col))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Keystroke, Modifiers};

    #[test]
    fn caret_fades_in_pulses_then_rests() {
        let ms = Duration::from_millis;
        assert_eq!(caret_pulse(ms(0), ms(0)), (0.0, CaretWake::Frame));
        assert_eq!(
            caret_pulse(ms(200), ms(200)),
            (1.0, CaretWake::After(ms(250)))
        );
        assert_eq!(caret_pulse(ms(700), ms(700)).0, CaretPulse::LOW);
        assert_eq!(caret_pulse(ms(950), ms(950)).1, CaretWake::Frame);
        let idle = CaretPulse::cycle() * CaretPulse::CYCLES;
        assert!(idle < Duration::from_secs(8));
        assert_eq!(caret_pulse(idle, idle), (1.0, CaretWake::Never));
    }

    fn key_event(key: &str, key_char: Option<&str>, modifiers: Modifiers) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke {
                modifiers,
                key: key.to_string(),
                key_char: key_char.map(str::to_string),
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    fn cmd_mod() -> Modifiers {
        Modifiers {
            platform: true,
            ..Modifiers::default()
        }
    }

    fn shift_mod() -> Modifiers {
        Modifiers {
            shift: true,
            ..Modifiers::default()
        }
    }

    fn alt_mod() -> Modifiers {
        Modifiers {
            alt: true,
            ..Modifiers::default()
        }
    }

    fn alt_shift_mod() -> Modifiers {
        Modifiers {
            alt: true,
            shift: true,
            ..Modifiers::default()
        }
    }

    #[test]
    fn types_unicode_backspace_clear_paste_submit_and_blur() {
        focus_changed(ActiveTextField::None);
        let mut buf = String::new();

        let ev = key_event("a", Some("a"), Modifiers::default());
        assert_eq!(
            apply_key_down(ActiveTextField::NewVideoPrompt, &mut buf, &ev, None),
            TextKeyOutcome::Changed
        );
        assert_eq!(buf, "a");

        let unicode = key_event("e", Some("é"), Modifiers::default());
        assert_eq!(
            apply_key_down(ActiveTextField::NewVideoPrompt, &mut buf, &unicode, None),
            TextKeyOutcome::Changed
        );
        assert_eq!(buf, "aé");

        let space = key_event("space", None, Modifiers::default());
        assert_eq!(
            apply_key_down(ActiveTextField::NewVideoPrompt, &mut buf, &space, None),
            TextKeyOutcome::Changed
        );
        assert_eq!(buf, "aé ");

        let paste = key_event("v", None, cmd_mod());
        assert_eq!(
            apply_key_down(
                ActiveTextField::NewVideoPrompt,
                &mut buf,
                &paste,
                Some("cut\r\nnow")
            ),
            TextKeyOutcome::Changed
        );
        assert_eq!(buf, "aé cut\nnow");

        let bs = key_event("backspace", None, Modifiers::default());
        assert_eq!(
            apply_key_down(ActiveTextField::NewVideoPrompt, &mut buf, &bs, None),
            TextKeyOutcome::Changed
        );
        assert_eq!(buf, "aé cut\nno");

        // Cmd+Backspace deletes the current line on multi-line fields.
        let cmd_bs = key_event("backspace", None, cmd_mod());
        assert_eq!(
            apply_key_down(ActiveTextField::NewVideoPrompt, &mut buf, &cmd_bs, None),
            TextKeyOutcome::Changed
        );
        assert_eq!(buf, "aé cut\n");

        // Cmd+A followed by Backspace clears the entire buffer.
        let select_all_ev = key_event("a", None, cmd_mod());
        assert_eq!(
            apply_key_down(
                ActiveTextField::NewVideoPrompt,
                &mut buf,
                &select_all_ev,
                None
            ),
            TextKeyOutcome::SelectionChanged
        );
        assert_eq!(
            apply_key_down(ActiveTextField::NewVideoPrompt, &mut buf, &bs, None),
            TextKeyOutcome::Changed
        );
        assert!(buf.is_empty());

        let enter = key_event("enter", None, Modifiers::default());
        assert_eq!(
            apply_key_down(ActiveTextField::ChatComposer, &mut buf, &enter, None),
            TextKeyOutcome::Submit(ActiveTextField::ChatComposer)
        );

        let esc = key_event("escape", None, Modifiers::default());
        assert_eq!(
            apply_key_down(ActiveTextField::ChatComposer, &mut buf, &esc, None),
            TextKeyOutcome::Blur
        );
    }

    #[test]
    fn single_line_paste_flattens_newlines_and_inactive_ignores() {
        focus_changed(ActiveTextField::None);
        let mut buf = String::new();
        let ev = key_event("x", Some("x"), Modifiers::default());
        assert_eq!(
            apply_key_down(ActiveTextField::None, &mut buf, &ev, None),
            TextKeyOutcome::Ignored
        );
        assert!(buf.is_empty());

        let paste = key_event("v", None, cmd_mod());
        assert_eq!(
            apply_key_down(
                ActiveTextField::PaletteQuery,
                &mut buf,
                &paste,
                Some("render\nnow")
            ),
            TextKeyOutcome::Changed
        );
        assert_eq!(buf, "render now");
    }

    #[test]
    fn every_active_text_field_supports_select_all_cut_copy_paste_and_caret_moves() {
        assert!(ActiveTextField::None.assert_all_listed());
        for &field in ActiveTextField::ALL {
            assert!(field.assert_all_listed());
            focus_changed(ActiveTextField::None);

            let mut buf = "hello world".to_string();

            // Cmd+A selects everything.
            let cmd_a = key_event("a", None, cmd_mod());
            assert_eq!(
                apply_key_down(field, &mut buf, &cmd_a, None),
                TextKeyOutcome::SelectionChanged,
                "{field:?}: cmd-a"
            );
            assert_eq!(
                selected_text(field, &buf).as_deref(),
                Some("hello world"),
                "{field:?}: full selection"
            );

            // Typing while all is selected replaces the buffer.
            let k = key_event("k", Some("k"), Modifiers::default());
            assert_eq!(
                apply_key_down(field, &mut buf, &k, None),
                TextKeyOutcome::Changed
            );
            assert_eq!(buf, "k", "{field:?}: typing replaces selection");
            assert_eq!(selected_text(field, &buf), None);

            // Paste inserts at caret; move left and replace a single word via Alt+Shift+Left.
            let paste = key_event("v", None, cmd_mod());
            apply_key_down(field, &mut buf, &paste, Some("ino trailer"));
            assert_eq!(buf, "kino trailer");

            let sel_word_left = key_event("left", None, alt_shift_mod());
            assert_eq!(
                apply_key_down(field, &mut buf, &sel_word_left, None),
                TextKeyOutcome::SelectionChanged
            );
            assert_eq!(selected_text(field, &buf).as_deref(), Some("trailer"));

            // Cut removes only the selected word.
            let cut = cut_selected(field, &mut buf);
            assert_eq!(cut.as_deref(), Some("trailer"));
            assert_eq!(buf, "kino ");

            // Move to start, insert prefix, verify caret sits in the middle.
            let home = key_event("home", None, Modifiers::default());
            apply_key_down(field, &mut buf, &home, None);
            assert_eq!(caret_pos(field, &buf), 0);
            assert!(paste_into(field, &mut buf, "my "));
            assert_eq!(buf, "my kino ");
            assert_eq!(caret_pos(field, &buf), 3);

            // Select right 4 chars with Shift+Right and replace with Delete.
            let sr = key_event("right", None, shift_mod());
            for _ in 0..4 {
                apply_key_down(field, &mut buf, &sr, None);
            }
            assert_eq!(selected_text(field, &buf).as_deref(), Some("kino"));
            let del = key_event("delete", None, Modifiers::default());
            apply_key_down(field, &mut buf, &del, None);
            assert_eq!(buf, "my  ");

            // End + Alt+Left jumps to word start.
            let end = key_event("end", None, Modifiers::default());
            apply_key_down(field, &mut buf, &end, None);
            assert_eq!(caret_pos(field, &buf), buf.len());
            let word_left = key_event("left", None, alt_mod());
            apply_key_down(field, &mut buf, &word_left, None);
            assert_eq!(caret_pos(field, &buf), 0);
        }
    }

    #[test]
    fn multiline_vertical_navigation_and_word_selection() {
        focus_changed(ActiveTextField::None);
        let mut buf = "first line\nsecond line\nthird".to_string();
        assert!(select_all(ActiveTextField::NewVideoPrompt, &buf));

        let left = key_event("left", None, Modifiers::default());
        apply_key_down(ActiveTextField::NewVideoPrompt, &mut buf, &left, None);
        assert_eq!(caret_pos(ActiveTextField::NewVideoPrompt, &buf), 0);

        let right = key_event("right", None, Modifiers::default());
        for _ in 0..3 {
            apply_key_down(ActiveTextField::NewVideoPrompt, &mut buf, &right, None);
        }
        assert_eq!(caret_pos(ActiveTextField::NewVideoPrompt, &buf), 3);

        let down = key_event("down", None, Modifiers::default());
        apply_key_down(ActiveTextField::NewVideoPrompt, &mut buf, &down, None);
        assert_eq!(
            caret_pos(ActiveTextField::NewVideoPrompt, &buf),
            "first line\nsec".len()
        );

        let shift_down = key_event("down", None, shift_mod());
        apply_key_down(ActiveTextField::NewVideoPrompt, &mut buf, &shift_down, None);
        assert_eq!(
            selected_text(ActiveTextField::NewVideoPrompt, &buf).as_deref(),
            Some("ond line\nthi")
        );

        // Word selection stops at punctuation cleanly.
        assert_eq!(word_around("make me a trailer.", 12), (10, 17));
        assert_eq!(word_around("hello world", 5), (5, 6));
        assert_eq!(word_around("café.", 2), (0, 5));
    }
}
