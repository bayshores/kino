//! The film over the whole window: how it grows there and back, the bar the pointer or the
//! keyboard brings up, and what a running and a finished render show. How these look is in
//! `stage_film.rs`.

use std::time::{Duration, Instant};

use gpui::{AnyElement, Context, Pixels, Point, Task, Window, div, prelude::*};

use super::KinoWorkspaceView;
use crate::motion::{SoftValue, now, since};
use crate::state::{ActiveRender, AppState, RenderDoneCard};
use crate::theme::KinoTheme;

/// The film grows over the window in this time, and goes back to its corner in the second one.
pub(super) const GROW: Duration = Duration::from_millis(1200);
const SHRINK: Duration = Duration::from_millis(900);
/// The bar leaves this long after the pointer or the keyboard last moved.
const BAR_STAYS: Duration = Duration::from_millis(2500);
/// The hand still moves a little after it pressed Play: that does not bring the bar up.
const HAND_SETTLES: Duration = Duration::from_millis(600);
const SAVING_FADE: Duration = Duration::from_millis(600);
/// The transport row and the panels fade this far into the move, so they never meet the bar.
const ROW_GONE_AT: f32 = 0.5;

/// What the film over the window keeps between frames.
pub(super) struct FilmView {
    /// 1 = the saved film: it stands whole over its words and buttons.
    pub saved: SoftValue,
    /// The last sign of the pointer or the keyboard while the film is grown.
    woken_at: Option<Instant>,
    /// VoiceOver is on: the bar stays, since its keys cannot be found while it is hidden.
    pub(super) voice_over: bool,
    pointer: Option<Point<Pixels>>,
    grown_since: Option<Instant>,
    /// Redraws when the bar is due to leave.
    bar_timer: Option<Task<()>>,
    /// The done part of the running render, between two reports of the engine.
    share: SoftValue,
    /// 1 = the pictures of a running render stand where the row and the timeline were.
    pub saving: SoftValue,
    /// 1 = the timeline's rows show, 0 = its strip; and the project they belong to.
    pub rows: SoftValue,
    rows_of: String,
    /// The render that just ended had the timeline's place, so its film is shown.
    pub watched: bool,
}

impl FilmView {
    pub fn new(state: &AppState) -> Self {
        let saved = if state.render_done.is_some() {
            1.0
        } else {
            0.0
        };
        let share = state
            .voice
            .active_render
            .as_ref()
            .map_or(0.0, |r| r.share());
        Self {
            saved: SoftValue::new(saved, GROW),
            woken_at: None,
            voice_over: false,
            pointer: None,
            grown_since: film_grown(state).then(now),
            bar_timer: None,
            share: SoftValue::new(share, Duration::from_millis(700)),
            saving: SoftValue::fade(
                if saves_here(state).is_some() {
                    1.0
                } else {
                    0.0
                },
                SAVING_FADE,
            ),
            rows: SoftValue::fade(
                if state.timeline_open { 1.0 } else { 0.0 },
                crate::motion::MotionSpec::REVEAL,
            ),
            rows_of: state.project.id.clone(),
            watched: false,
        }
    }
}

/// Whether the film belongs over the whole window: the person asked for it (Full screen, `+`), or
/// it was just saved. Playing alone never does this: the film plays where it is. A question,
/// wherever it is asked, or a menu of the row under it brings the row and the panel back.
pub(super) fn film_grown(state: &AppState) -> bool {
    state.stage_shows_video()
        && !state.stage_awaiting_visuals()
        && !state.redo_popover_open
        && state.voice.inline_confirm_prompt.is_none()
        && state.decision.is_none()
        && (state.stage_maximized || state.render_done.is_some())
}

/// The running render that takes the timeline's place: a final one, or one the person started.
fn saves_here(state: &AppState) -> Option<&ActiveRender> {
    let render = state.voice.active_render.as_ref()?;
    (render.takes_stage && state.stage_shows_video()).then_some(render)
}

impl KinoWorkspaceView {
    /// Sends the film to where it belongs now. Called on every draw of the window.
    pub(super) fn aim_film(
        &mut self,
        window: &mut Window,
        reduce_motion: bool,
        cx: &mut gpui::App,
    ) {
        let grown = film_grown(&self.state);
        let at = now();
        let (target, pace) = if grown { (1.0, GROW) } else { (0.0, SHRINK) };
        self.stage_max_anim.set_over(target, pace, at);
        let saved = if grown && self.state.render_done.is_some() {
            1.0
        } else {
            0.0
        };
        self.film.saved.set_over(saved, pace, at);
        if grown != self.film.grown_since.is_some() {
            self.film.grown_since = grown.then_some(at);
            self.film.woken_at = None;
            // The button that was pressed goes away with its row: the keys stay with the window.
            window.focus(&self.focus_handle, cx);
            if grown {
                // So does the note field: its words are kept, and the keys drive the film.
                self.active_field = crate::input::ActiveTextField::None;
            }
        }
        match &self.state.voice.active_render {
            Some(render) => self.film.share.set(render.share(), at),
            // The pictures of a saved film stay lit until they are gone.
            None if self.film.saving.value_at(at) > 0.004 => {
                if self.state.render_done.is_some() {
                    self.film.share.set(1.0, at);
                }
            }
            None => self.film.share.snap(0.0),
        }
        // The film grows over the pictures of a render that is done: the timeline under them does
        // not come back first.
        let covered = grown && self.stage_max_anim.value_at(at) < ROW_GONE_AT;
        if self.saving_render().is_some() {
            self.film.saving.set(1.0, at);
        } else if !covered {
            self.film.saving.set(0.0, at);
        }
        self.film
            .rows
            .set(if self.state.timeline_open { 1.0 } else { 0.0 }, at);
        if self.film.rows_of != self.state.project.id {
            self.film.rows_of = self.state.project.id.clone();
            self.film
                .rows
                .snap(if self.state.timeline_open { 1.0 } else { 0.0 });
        }
        // These ask for the next frame while they move.
        self.film.rows.sample(window, reduce_motion);
        self.film.saved.sample(window, reduce_motion);
        self.film.share.sample(window, reduce_motion);
        self.film.saving.sample(window, reduce_motion);
    }

    /// How much of the transport row and the timeline is gone (0 to 1): the film grew over them,
    /// or a film's saved pictures or the choices stand there.
    pub(super) fn row_gone(&self) -> f32 {
        let at = now();
        let grown = (self.stage_max_anim.value_at(at) / ROW_GONE_AT).clamp(0.0, 1.0);
        // The row is out before the pictures are in, so their words never cross.
        let taken = self.film.saving.value_at(at).max(self.choices_shown());
        grown.max((taken * 2.0).clamp(0.0, 1.0))
    }

    /// The pointer moved: over a grown film that brings the bar up.
    pub(super) fn film_pointer_moved(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        if self.film.pointer.replace(at) == Some(at) {
            return;
        }
        let settled = self
            .film
            .grown_since
            .is_some_and(|since_grown| since(since_grown) >= HAND_SETTLES);
        if settled {
            self.wake_film_bar(cx);
        }
    }

    /// Shows the bar and starts its time again.
    pub(super) fn wake_film_bar(&mut self, cx: &mut Context<Self>) {
        if self.film.grown_since.is_none() {
            return;
        }
        let shown = self.film_bar_shown();
        self.film.woken_at = Some(now());
        if !shown {
            cx.notify();
        }
        if self.film.bar_timer.is_some() {
            return;
        }
        // One timer, however much the pointer moves: it looks again when the time is over.
        self.film.bar_timer = Some(cx.spawn(async move |weak, cx| {
            let mut wait = BAR_STAYS;
            loop {
                cx.background_executor().timer(wait).await;
                let left = weak.update(cx, |view, cx| {
                    let left = view
                        .film
                        .woken_at
                        .map_or(Duration::ZERO, |at| BAR_STAYS.saturating_sub(since(at)));
                    if left.is_zero() {
                        view.film.bar_timer = None;
                        cx.notify();
                    }
                    left
                });
                match left {
                    Ok(left) if !left.is_zero() => wait = left.max(Duration::from_millis(16)),
                    _ => break,
                }
            }
        }));
    }

    /// The bar is there while the hand or the keyboard moves, and as long as a large film rests.
    fn film_bar_shown(&self) -> bool {
        self.state.render_done.is_none()
            && self.film.grown_since.is_some()
            && (!self.state.playing
                || self.film.voice_over
                || self
                    .film
                    .woken_at
                    .is_some_and(|woken| since(woken) < BAR_STAYS))
    }

    /// What stands over the grown film: the bar, or the words and buttons of a saved one. `None`
    /// while the film is in its corner.
    pub(super) fn film_overlay(
        &self,
        theme: &KinoTheme,
        (w, h): (f32, f32),
        window: &Window,
        cx: &gpui::App,
    ) -> Option<AnyElement> {
        let grow = self.stage_max_anim.value_at(now());
        if grow <= 0.001 && self.film.grown_since.is_none() {
            return None;
        }
        // A button of the bar that the keyboard is on keeps the bar there.
        let on_button = window.last_input_was_keyboard()
            && !self.focus_handle.is_focused(window)
            && window.focused(cx).is_some();
        let bar = grow > ROW_GONE_AT
            && self.film.grown_since.is_some()
            && self.state.render_done.is_none()
            && (self.film_bar_shown() || on_button);
        let handler = self.stage_event_handler();
        let bar_parts = bar.then(|| crate::stage_film::BarParts::of(&self.state));
        let (bar_theme, bar_handler) = (*theme, handler.clone());
        let saved = self
            .state
            .render_done
            .clone()
            .filter(|_| self.film.grown_since.is_some() && grow > ROW_GONE_AT);
        let title = self.state.project.title.clone();
        let shape = (self.state.project.width, self.state.project.height);
        let (saved_theme, playing) = (*theme, self.state.playing);
        Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    crate::motion::presence_keep("film-bar", bar_parts, move |parts, t| {
                        crate::stage_film::play_bar(parts, &bar_theme, (w, h), t, &bar_handler)
                    })
                    .durations(Duration::from_millis(350), Duration::from_millis(300)),
                )
                .child(
                    crate::motion::presence_keep("film-saved", saved, move |card, t| {
                        crate::stage_film::saved_screen(
                            &card,
                            &title,
                            playing,
                            &saved_theme,
                            shape,
                            (w, h),
                            t,
                            &handler,
                        )
                    })
                    .durations(Duration::from_millis(600), Duration::from_millis(400)),
                )
                .into_any_element(),
        )
    }

    /// The film's pictures that light up while it is saved, over the transport row and the
    /// timeline. Gone while the film is grown.
    pub(super) fn film_saving(
        &self,
        theme: &KinoTheme,
        (w, h): (f32, f32),
    ) -> impl IntoElement + use<> {
        let render = self.saving_render().cloned();
        let share = self.film.share.value_at(now());
        let left = 1.0 - (self.stage_max_anim.value_at(now()) / ROW_GONE_AT).clamp(0.0, 1.0);
        let aspect =
            self.state.project.width.max(1) as f32 / self.state.project.height.max(1) as f32;
        let (theme, handler) = (*theme, self.stage_event_handler());
        crate::motion::presence_keep("film-saving", render, move |render, t| {
            let t = ((t - 0.4) / 0.6).max(0.0) * left;
            crate::stage_film::saving_screen(&render, share, aspect, &theme, (w, h), t, &handler)
        })
        .durations(SAVING_FADE, Duration::from_millis(400))
    }

    /// The running render that takes the timeline's place.
    pub(super) fn saving_render(&self) -> Option<&ActiveRender> {
        saves_here(&self.state)
    }

    // ---- What the engine says about renders ---------------------------------------------------

    /// Whether a render of `project_id` is about the open video (older data names none).
    fn render_is_here(&self, project_id: &str) -> bool {
        project_id.is_empty() || project_id == self.state.project.id
    }

    /// A render waits or runs. What is already known about it stays.
    pub(super) fn take_render(&mut self, mut render: ActiveRender) {
        if !self.render_is_here(&render.project_id) {
            return;
        }
        if let Some(old) = self.state.voice.active_render.take() {
            render.takes_stage |= old.takes_stage;
            if render.frames_total == 0 && old.frames_total > 0 {
                render = ActiveRender {
                    progress_pct: old.progress_pct,
                    eta_label: old.eta_label,
                    frames_done: old.frames_done,
                    frames_total: old.frames_total,
                    ..render
                };
            }
        }
        self.state.voice.active_render = Some(render);
        self.state.render_failed = None;
        self.state.render_done = None;
    }

    pub(super) fn take_render_frames(
        &mut self,
        project_id: &str,
        done: u64,
        total: u64,
        secs_left: Option<u64>,
    ) {
        if self.render_is_here(project_id)
            && let Some(render) = &mut self.state.voice.active_render
        {
            render.set_frames(done, total, secs_left);
        }
    }

    /// A finished render: a final one, or one the person started, plays over the window. An
    /// agent's draft only leaves its short notice.
    pub(super) fn show_render_done(&mut self, card: RenderDoneCard, cx: &mut Context<Self>) {
        let watched = self.saving_render().is_some() || std::mem::take(&mut self.film.watched);
        if !self.render_is_here(&card.project_id) || !(card.is_final || watched) {
            return;
        }
        self.state.render_done = Some(card);
        self.play_from_start(cx);
    }

    /// Plays the whole film once from its first frame.
    pub(super) fn play_from_start(&mut self, cx: &mut Context<Self>) {
        if !self.video_on_screen() {
            return;
        }
        self.seek_to(0.0);
        self.state.playing = true;
        self.sync_playback_loop(cx);
    }

    /// Back to the editor. A large film that plays goes on in its place; a saved one stops.
    pub(super) fn leave_film(&mut self, cx: &mut Context<Self>) {
        self.state.stage_maximized = false;
        if self.state.render_done.take().is_some() {
            self.state.playing = false;
        }
        self.sync_playback_loop(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::film_grown;
    use crate::fixtures::fixture;

    #[test]
    fn play_leaves_the_film_where_it_is() {
        let mut state = fixture("cutting").unwrap();
        state.playing = true;
        assert!(!film_grown(&state));
        state.stage_maximized = true;
        assert!(film_grown(&state));
    }

    #[test]
    fn a_question_brings_the_film_back_from_the_whole_window() {
        let mut state = fixture("waiting").unwrap();
        state.playing = true;
        state.stage_maximized = true;
        assert!(!film_grown(&state));
        state.decision = None;
        state.stage_mode = crate::state::StageMode::Live;
        assert!(film_grown(&state));
    }
}
