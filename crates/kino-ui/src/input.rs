//! Interactive keyboard text input state, `KeyDownEvent` handling, and focused caret rendering.
//!
//! Used by `KinoWorkspaceView` across every editable surface (`NewVideoPrompt`, `ChatComposer`,
//! `PaletteQuery`, `StudioSearch`, `ShareLabel`, `ShotNote`). When any field is active, the root
//! workspace switches its GPUI key context away from single-letter transport shortcuts so typing
//! characters such as `space`, `r`, `f`, `u`, `2`, `3`, `:`, or `?` enters text cleanly.

use gpui::{
    App, Bounds, Div, Element, ElementId, GlobalElementId, Hsla, InspectorElementId, KeyDownEvent,
    LayoutId, Pixels, Position, StyledText, TextLayout, Window, div, prelude::*, px,
};

use crate::theme::{Geometry, KinoTheme};

/// Identifies which text field currently owns keyboard input focus in `KinoWorkspaceView`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ActiveTextField {
    #[default]
    None,
    NewVideoPrompt,
    ChatComposer,
    PaletteQuery,
    StudioSearch,
    ShareLabel,
    ShotNote,
    DecisionNote,
    ProjectsSearch,
    StageNote,
    SettingsPackPath,
    SettingsExportFolder,
    SettingsFreesoundKey,
}

impl ActiveTextField {
    /// Returns `true` when any text input field is focused.
    pub fn is_active(self) -> bool {
        self != Self::None
    }

    /// Returns `true` when this field represents a single-line search or label input.
    pub fn is_single_line(self) -> bool {
        matches!(
            self,
            Self::PaletteQuery
                | Self::StudioSearch
                | Self::ShareLabel
                | Self::ShotNote
                | Self::ProjectsSearch
                | Self::SettingsPackPath
                | Self::SettingsExportFolder
                | Self::SettingsFreesoundKey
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
    /// User pressed Enter to submit the active text field.
    Submit(ActiveTextField),
    /// User pressed Cmd/Ctrl+Enter to submit urgently (for example urgent frame note or chat).
    SubmitUrgent(ActiveTextField),
    /// User pressed Up/Down arrow inside a list-backed query field (for example Command Palette).
    MoveList(i32),
    /// User pressed Escape to blur the active text field.
    Blur,
}

/// Applies a GPUI `KeyDownEvent` to `buffer` when `field` is active.
///
/// Handles:
/// - Printable Unicode input via `event.keystroke.key_char` (with `space` fallback)
/// - `Backspace` (pop last scalar) and `Cmd+Backspace` / `Ctrl+Backspace` (clear buffer)
/// - `Cmd+V` / `Ctrl+V` clipboard paste using `clipboard_text`
/// - `Enter` / `Return` submission (or soft space/newline when `Shift` is held on multi-line fields)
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

    if key.eq_ignore_ascii_case("escape") {
        return TextKeyOutcome::Blur;
    }

    if key.eq_ignore_ascii_case("enter") || key.eq_ignore_ascii_case("return") {
        if cmd && !field.is_single_line() {
            return TextKeyOutcome::SubmitUrgent(field);
        }
        if ks.modifiers.shift && !field.is_single_line() {
            buffer.push('\n');
            return TextKeyOutcome::Changed;
        }
        return TextKeyOutcome::Submit(field);
    }

    if field == ActiveTextField::PaletteQuery {
        if key.eq_ignore_ascii_case("up") {
            return TextKeyOutcome::MoveList(-1);
        }
        if key.eq_ignore_ascii_case("down") {
            return TextKeyOutcome::MoveList(1);
        }
    }

    if key.eq_ignore_ascii_case("backspace") {
        if cmd {
            if !buffer.is_empty() {
                buffer.clear();
                return TextKeyOutcome::Changed;
            }
            return TextKeyOutcome::Changed;
        }
        if ks.modifiers.alt {
            // Option+Backspace deletes the last word cleanly.
            while buffer.ends_with(char::is_whitespace) {
                buffer.pop();
            }
            while let Some(ch) = buffer.chars().last() {
                if ch.is_whitespace() {
                    break;
                }
                buffer.pop();
            }
            return TextKeyOutcome::Changed;
        }
        buffer.pop();
        return TextKeyOutcome::Changed;
    }

    if cmd && key.eq_ignore_ascii_case("v") {
        if let Some(pasted) = clipboard_text {
            let cleaned = sanitize_pasted_text(pasted, field.is_single_line());
            if !cleaned.is_empty() {
                buffer.push_str(&cleaned);
                return TextKeyOutcome::Changed;
            }
        }
        return TextKeyOutcome::Changed;
    }

    // Do not swallow Cmd/Ctrl shortcuts (e.g. Cmd+K, Cmd+Shift+T, Cmd+Z, Cmd+,).
    if cmd {
        return TextKeyOutcome::Ignored;
    }

    if let Some(key_char) = &ks.key_char {
        let filtered: String = key_char.chars().filter(|ch| !ch.is_control()).collect();
        if !filtered.is_empty() {
            buffer.push_str(&filtered);
            return TextKeyOutcome::Changed;
        }
    }

    if key.eq_ignore_ascii_case("space") {
        buffer.push(' ');
        return TextKeyOutcome::Changed;
    }

    TextKeyOutcome::Ignored
}

fn sanitize_pasted_text(raw: &str, single_line: bool) -> String {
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

/// Returns the crisp `theme.accent` border color when focused, or `theme.line` when blurred.
pub fn input_border_color(focused: bool, theme: &KinoTheme) -> Hsla {
    if focused { theme.accent } else { theme.line }
}

/// Renders a crisp steady `1.5px` vertical caret in `theme.accent`.
pub fn text_caret(theme: &KinoTheme) -> Div {
    div()
        .w(px(1.5))
        .h(px(16.0))
        .flex_shrink_0()
        .bg(theme.accent)
}

/// Caret drawn right after a byte position of a text that may wrap over several lines. Add it
/// to the same parent as the text, after it.
struct CaretAfterText {
    layout: TextLayout,
    index: usize,
    color: Hsla,
}

impl Element for CaretAfterText {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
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
        let style = gpui::Style {
            position: Position::Absolute,
            ..Default::default()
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
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        _cx: &mut App,
    ) {
        let Some(end) = self.layout.position_for_index(self.index) else {
            return;
        };
        let caret_h = px(16.0);
        let line_h = self.layout.line_height();
        window.paint_quad(gpui::fill(
            Bounds {
                origin: gpui::point(end.x + px(1.0), end.y + (line_h - caret_h) * 0.5),
                size: gpui::size(px(1.5), caret_h),
            },
            self.color,
        ));
    }
}

/// Renders editable single-line text (or placeholder when empty) with an optional focused caret.
pub fn render_editable_line(
    value: &str,
    placeholder: &str,
    focused: bool,
    placeholder_color: Hsla,
    theme: &KinoTheme,
) -> Div {
    let is_empty = value.is_empty();
    let mut row = div()
        .flex_1()
        .min_w(px(0.0))
        .overflow_hidden()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(1.0));

    if is_empty {
        if focused {
            row = row.child(text_caret(theme));
        }
        row = row.child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_size(px(Geometry::TEXT_BODY))
                .text_color(placeholder_color)
                .child(placeholder.to_string()),
        );
    } else {
        row = row.child(
            div()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_size(px(Geometry::TEXT_BODY))
                .text_color(theme.fg0)
                .child(value.to_string()),
        );
        if focused {
            row = row.child(text_caret(theme));
        }
    }

    row
}

/// Renders editable multi-line text (wrapping lines and displaying explicit newlines) with a caret.
pub fn render_editable_multiline(
    value: &str,
    placeholder: &str,
    focused: bool,
    placeholder_color: Hsla,
    text_color: Hsla,
    theme: &KinoTheme,
) -> Div {
    let mut col = div().w_full().min_w(px(0.0)).flex().flex_col().gap(px(2.0));

    if value.is_empty() {
        let mut row = div().flex().flex_row().items_center().gap(px(1.0));
        if focused {
            row = row.child(text_caret(theme));
        }
        row = row.child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(Geometry::TEXT_BODY))
                .text_color(placeholder_color)
                .child(placeholder.to_string()),
        );
        return col.child(row);
    }

    let lines: Vec<&str> = value.split('\n').collect();
    let last_idx = lines.len().saturating_sub(1);
    for (idx, line) in lines.into_iter().enumerate() {
        let mut row = div()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(1.0));
        let caret_here = focused && idx == last_idx;
        if line.is_empty() {
            if caret_here {
                row = row.child(text_caret(theme));
            }
        } else {
            let text = StyledText::new(line.to_string());
            let layout = text.layout().clone();
            row = row.child(
                div()
                    .w_full()
                    .min_w(px(0.0))
                    .text_size(px(Geometry::TEXT_BODY))
                    .text_color(text_color)
                    .child(text),
            );
            if caret_here {
                // The line may wrap, so the caret is drawn where the laid-out text ends.
                row = row.child(CaretAfterText {
                    layout,
                    index: line.len(),
                    color: theme.accent,
                });
            }
        }
        col = col.child(row);
    }

    col
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Keystroke, Modifiers};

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

    #[test]
    fn types_unicode_backspace_clear_paste_submit_and_blur() {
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

        let paste = key_event(
            "v",
            None,
            Modifiers {
                platform: true,
                ..Modifiers::default()
            },
        );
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

        let cmd_bs = key_event(
            "backspace",
            None,
            Modifiers {
                platform: true,
                ..Modifiers::default()
            },
        );
        assert_eq!(
            apply_key_down(ActiveTextField::NewVideoPrompt, &mut buf, &cmd_bs, None),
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
        let mut buf = String::new();
        let ev = key_event("x", Some("x"), Modifiers::default());
        assert_eq!(
            apply_key_down(ActiveTextField::None, &mut buf, &ev, None),
            TextKeyOutcome::Ignored
        );
        assert!(buf.is_empty());

        let paste = key_event(
            "v",
            None,
            Modifiers {
                platform: true,
                ..Modifiers::default()
            },
        );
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
}
