//! The moving hint in Home's empty prompt box: its letters come in one after another, it rests,
//! then it makes room for the next hint. It goes away when the box is selected. After one pass it
//! stands still, and a hint that stands still asks for no frames.

use std::time::{Duration, Instant};

use gpui::{
    App, Hsla, IntoElement, ParentElement, RenderOnce, SharedString, Styled, TextRun, Window,
    canvas, div, point, px, transparent_black,
};

use crate::motion::{EASE_IN, EASE_OUT, mix, motion_reduced};

/// How long all letters of a hint take to come in, and one letter of it.
const ENTER: Duration = Duration::from_millis(1500);
const LETTER_IN: Duration = Duration::from_millis(560);
/// How long a hint stands still before the next one.
const REST: Duration = Duration::from_millis(4600);
/// How long all letters take to leave, and one letter of them.
const LEAVE: Duration = Duration::from_millis(850);
const LETTER_OUT: Duration = Duration::from_millis(300);
/// How long the hint takes to go away when the box is selected.
const HIDE: Duration = Duration::from_millis(120);
/// How far a letter rises as it comes in.
const RISE: f32 = 9.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Step {
    #[default]
    Gone,
    Enter,
    Rest,
    Leave,
}

/// What to draw now: which hint, where it is in its step, and how much of it shows.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    line: usize,
    step: Step,
    age: Duration,
    alpha: f32,
}

/// When the hint needs its next frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wake {
    Never,
    Frame,
    At(Instant),
}

/// The hint between frames.
#[derive(Default)]
struct Hint {
    line: usize,
    /// How many changes are left before it stands still.
    left: usize,
    step: Step,
    since: Option<Instant>,
    /// When the box was selected, while the hint fades.
    hiding: Option<Instant>,
    timer: Option<Instant>,
}

impl Hint {
    fn go(&mut self, step: Step, at: Instant) {
        self.step = step;
        self.since = Some(at);
    }

    /// Moves on to `now`. `awake` is false while another app is in front: the hint then finishes
    /// its step and waits.
    fn step(&mut self, lines: usize, shown: bool, awake: bool, still: bool, now: Instant) -> Wake {
        if !shown {
            if self.step == Step::Gone {
                return Wake::Never;
            }
            let since = *self.hiding.get_or_insert(now);
            if still || now.saturating_duration_since(since) >= HIDE {
                *self = Self::default();
                return Wake::Never;
            }
            return Wake::Frame;
        }
        if still {
            *self = Self::default();
            self.go(Step::Rest, now);
            return Wake::Never;
        }
        if self.step == Step::Gone || self.hiding.is_some() {
            *self = Self {
                left: if lines > 1 { lines } else { 0 },
                ..Self::default()
            };
            self.go(Step::Enter, now);
        }
        let since = self.since.unwrap_or(now);
        let age = now.saturating_duration_since(since);
        match self.step {
            Step::Enter if age >= ENTER => self.go(Step::Rest, now),
            Step::Rest if awake && self.left > 0 && age >= REST => self.go(Step::Leave, now),
            Step::Leave if age >= LEAVE => {
                self.left -= 1;
                self.line = (self.line + 1) % lines.max(1);
                self.go(Step::Enter, now);
            }
            _ => {}
        }
        match self.step {
            Step::Rest if awake && self.left > 0 => Wake::At(self.since.unwrap_or(now) + REST),
            Step::Rest | Step::Gone => Wake::Never,
            Step::Enter | Step::Leave => Wake::Frame,
        }
    }

    fn pose(&self, now: Instant) -> Pose {
        let since = |then: Option<Instant>| {
            then.map_or(Duration::ZERO, |then| now.saturating_duration_since(then))
        };
        Pose {
            line: self.line,
            step: self.step,
            // A hint that is hiding stays as it was.
            age: match self.hiding {
                Some(at) => at.saturating_duration_since(self.since.unwrap_or(at)),
                None => since(self.since),
            },
            alpha: 1.0 - (since(self.hiding).as_secs_f32() / HIDE.as_secs_f32()).min(1.0),
        }
    }
}

/// How much letter `at` of `count` shows (0 to 1), and how far below its place it is.
fn letter(step: Step, age: Duration, at: usize, count: usize) -> (f32, f32) {
    let along = |all: Duration, one: Duration| {
        let start = (all - one).as_secs_f32() * at as f32 / count.saturating_sub(1).max(1) as f32;
        ((age.as_secs_f32() - start) / one.as_secs_f32()).clamp(0.0, 1.0)
    };
    match step {
        Step::Gone => (0.0, 0.0),
        Step::Rest => (1.0, 0.0),
        Step::Enter => {
            let t = EASE_OUT.sample(along(ENTER, LETTER_IN));
            (t, (1.0 - t) * RISE)
        }
        Step::Leave => {
            let t = EASE_IN.sample(along(LEAVE, LETTER_OUT));
            (1.0 - t, -t * RISE * 0.6)
        }
    }
}

/// Draws `lines` one after another over the first line of an empty text box while `shown`. The
/// parent must be `relative()` and set the words' size and line height. Letters come in as `ink`
/// and settle to `color`.
#[derive(IntoElement)]
pub(crate) struct PromptHint {
    pub lines: Vec<SharedString>,
    pub shown: bool,
    pub color: Hsla,
    pub ink: Hsla,
}

impl RenderOnce for PromptHint {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state("prompt-hint", cx, |_, _| Hint::default());
        let (still, awake) = (motion_reduced(cx), window.is_window_active());
        let now = crate::motion::now();
        let (pose, wake) = state.update(cx, |hint, _| {
            let mut wake = hint.step(self.lines.len(), self.shown, awake, still, now);
            // One timer for the end of a rest, however often the page is drawn meanwhile.
            if let Wake::At(due) = wake {
                if hint.timer == Some(due) {
                    wake = Wake::Never;
                }
                hint.timer = Some(due);
            }
            (hint.pose(now), wake)
        });
        match wake {
            Wake::Never => {}
            Wake::Frame => window.request_animation_frame(),
            Wake::At(due) => {
                let view = window.current_view();
                cx.spawn(async move |cx| {
                    let wait = due.saturating_duration_since(now);
                    cx.background_executor().timer(wait).await;
                    cx.update(|cx| cx.notify(view));
                })
                .detach();
            }
        }
        let words = self.lines.get(pose.line).cloned().unwrap_or_default();
        let (color, ink) = (self.color, self.ink);
        div().absolute().inset_0().child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    if pose.step == Step::Gone || words.is_empty() {
                        return;
                    }
                    let style = window.text_style();
                    let line_h = window.line_height();
                    let run = TextRun {
                        len: words.len(),
                        font: style.font(),
                        color: transparent_black(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let shape = |size| {
                        let system = window.text_system();
                        system.shape_line(words.clone(), size, std::slice::from_ref(&run), None)
                    };
                    let size = style.font_size.to_pixels(window.rem_size());
                    let mut line = shape(size);
                    if line.width > bounds.size.width {
                        line = shape(size * (bounds.size.width / line.width));
                    }
                    let base = (line_h - line.ascent - line.descent) * 0.5 + line.ascent;
                    let count = line.runs.iter().map(|run| run.glyphs.len()).sum();
                    let mut at = 0;
                    for run in &line.runs {
                        for glyph in run.glyphs.iter() {
                            let (shows, lower) = letter(pose.step, pose.age, at, count);
                            at += 1;
                            if shows <= 0.0 {
                                continue;
                            }
                            let place = bounds.origin + glyph.position + point(px(0.0), base);
                            let tone = mix(ink, color, shows);
                            let _ = window.paint_glyph(
                                place + point(px(0.0), px(lower)),
                                run.font_id,
                                glyph.id,
                                line.font_size,
                                tone.opacity(shows * pose.alpha),
                            );
                        }
                    }
                },
            )
            .size_full(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hint_moves_on_stops_after_one_pass_and_leaves_when_the_box_is_selected() {
        let mut now = Instant::now();
        let mut hint = Hint::default();
        let mut seen = Vec::new();
        // Each wake is followed as the window would follow it, until the hint asks for nothing.
        for _ in 0..100_000 {
            match hint.step(3, true, true, false, now) {
                Wake::Frame => now += Duration::from_millis(16),
                Wake::At(due) => now = due,
                Wake::Never => break,
            }
            if seen.last() != Some(&hint.line) {
                seen.push(hint.line);
            }
        }
        assert_eq!(seen, [0, 1, 2, 0]);
        assert_eq!(hint.pose(now).step, Step::Rest);
        assert_eq!(hint.step(3, true, true, false, now + REST * 9), Wake::Never);

        // Selecting the box: gone within the short fade, with nothing typed.
        assert_eq!(hint.step(3, false, true, false, now), Wake::Frame);
        assert_eq!(hint.step(3, false, true, false, now + HIDE), Wake::Never);
        assert_eq!(hint.pose(now + HIDE).step, Step::Gone);
        // Left empty, it comes in again from the first hint.
        assert_eq!(hint.step(3, true, true, false, now + HIDE), Wake::Frame);
        assert_eq!(hint.pose(now + HIDE).line, 0);

        // Behind another app it finishes coming in and waits; with less motion it only stands.
        let later = now + HIDE + ENTER;
        assert_eq!(hint.step(3, true, false, false, later), Wake::Never);
        assert_eq!(Hint::default().step(3, true, true, true, now), Wake::Never);
    }

    #[test]
    fn letters_come_in_from_the_left_and_all_arrive() {
        let half = ENTER / 2;
        assert!(letter(Step::Enter, half, 0, 40).0 > 0.99);
        assert_eq!(letter(Step::Enter, half, 39, 40).0, 0.0);
        for at in 0..40 {
            assert!(letter(Step::Enter, ENTER, at, 40).0 > 0.999);
            assert!(letter(Step::Leave, LEAVE, at, 40).0 < 0.001);
        }
    }
}
