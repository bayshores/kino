//! Interactive keyboard text input state, `KeyDownEvent` handling, and focused caret rendering.
//!
//! Used by `KinoWorkspaceView` across every editable surface (`NewVideoPrompt`, `ChatComposer`,
//! `PaletteQuery`, `ToolSearch`, `ShareLabel`, `ShotNote`). When any field is active, the root
//! workspace switches its GPUI key context away from single-letter transport shortcuts so typing
//! characters such as `space`, `r`, `f`, `u`, `2`, `3`, `:`, or `?` enters text cleanly.

use gpui::{
    App, Bounds, Div, Element, ElementId, GlobalElementId, Hsla, InspectorElementId, KeyDownEvent,
    LayoutId, Pixels, Position, StyledText, TextLayout, Window, div, prelude::*, px,
};

use std::time::{Duration, Instant};

use crate::motion::{EASE_OUT, MotionSpec, lerp, mix, motion_reduced, tween_on};
use crate::theme::{Geometry, KinoTheme};

/// How long placeholder words take to fade out on the first key and back in when emptied.
const PLACEHOLDER_FADE: Duration = Duration::from_millis(120);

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
                | Self::ToolSearch
                | Self::ShareLabel
                | Self::ShotNote
                | Self::ProjectsSearch
                | Self::SettingsPackPath
                | Self::SettingsExportFolder
                | Self::SettingsFreesoundKey
                | Self::ActivityFilter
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

/// When the caret appeared, when the text last changed, and the one wake-up it has asked for.
#[derive(Clone, Copy)]
struct CaretState {
    focused_at: Instant,
    typed_at: Instant,
    text_key: u64,
    wake_at: Option<Instant>,
}

/// A caret that fades in on focus and then pulses softly. It is drawn in its own small box, or,
/// when `after` is set, right after a byte position of a text that may wrap over several lines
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
                Bounds {
                    origin: gpui::point(end.x + px(1.0), end.y + (line_h - caret_h) * 0.5),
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
        let now = Instant::now();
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

/// A short number that changes when the text changes, so the caret knows a key was typed.
fn text_key(value: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// Element ids for one field's placeholder and caret, taken from its placeholder words.
fn field_ids(placeholder: &str) -> (ElementId, ElementId) {
    let key = text_key(placeholder);
    (
        ElementId::from(("field-placeholder", key)),
        ElementId::from(("field-caret", key)),
    )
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
            .text_size(px(Geometry::TEXT_BODY))
            .text_color(color)
            .opacity(t)
            .child(words);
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

/// Renders editable single-line text (or placeholder when empty) with an optional focused caret.
pub fn render_editable_line(
    value: &str,
    placeholder: &str,
    focused: bool,
    placeholder_color: Hsla,
    theme: &KinoTheme,
) -> Div {
    let is_empty = value.is_empty();
    let (placeholder_id, caret_id) = field_ids(placeholder);
    let key = text_key(value);
    let mut row = div()
        .relative()
        .flex_1()
        .min_w(px(0.0))
        .overflow_hidden()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(1.0));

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
            row = row.child(pulse_caret(caret_id, key, theme));
        }
        row = row.child(fading_placeholder(
            placeholder_id,
            placeholder,
            false,
            placeholder_color,
            true,
        ));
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
    let mut col = div()
        .relative()
        .w_full()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(2.0));
    let (placeholder_id, caret_id) = field_ids(placeholder);
    let key = text_key(value);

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
        return col.child(row);
    }
    col = col.child(fading_placeholder(
        placeholder_id,
        placeholder,
        false,
        placeholder_color,
        false,
    ));
    let mut caret_id = Some(caret_id);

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
            if let Some(id) = caret_here.then(|| caret_id.take()).flatten() {
                row = row.child(pulse_caret(id, key, theme));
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
            if let Some(id) = caret_here.then(|| caret_id.take()).flatten() {
                // The line may wrap, so the caret is drawn where the laid-out text ends.
                let mut caret = pulse_caret(id, key, theme);
                caret.after = Some((layout, line.len()));
                row = row.child(caret);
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
