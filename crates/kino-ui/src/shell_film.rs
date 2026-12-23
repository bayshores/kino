//! The film over the whole window: how it grows there and back, the bar the pointer or the
//! keyboard brings up, and what a running and a finished render show. How these look is in
//! `stage_film.rs`.

use std::time::{Duration, Instant};

use gpui::{AnyElement, Context, Pixels, Point, Task, Window, div, prelude::*};

use super::KinoWorkspaceView;
use crate::live_bridge::{RenderOutcome, UiCommand};
use crate::motion::{SoftValue, now, since};
use crate::state::{ActiveRender, AppState};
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
        && state.filming.is_none()
        && (state.stage_maximized || state.render_done.is_some())
}

/// The running render that takes the timeline's place: a final one, or one the person started.
fn saves_here(state: &AppState) -> Option<&ActiveRender> {
    let render = state.voice.active_render.as_ref()?;
    let shows = state.stage_shows_video() && !state.films_on_stage();
    (render.takes_stage && shows).then_some(render)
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
        let taken = (self.film.saving.value_at(at))
            .max(self.choices_shown())
            .max(self.shoot_shown());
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
            let other = !old.job_id.is_empty() && old.job_id != render.job_id;
            if other && old.takes_stage && !render.takes_stage {
                // An agent's draft beside the person's export: the export stays on screen.
                self.state.voice.active_render = Some(old);
                return;
            }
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

    /// Whether the window shows exactly this render: an agent's draft can run beside the person's
    /// export of the same video.
    fn render_is_shown(&self, project_id: &str, job_id: &str) -> bool {
        let shown = self.state.voice.active_render.as_ref();
        self.render_is_here(project_id) && shown.is_some_and(|render| render.job_id == job_id)
    }

    pub(super) fn take_render_frames(
        &mut self,
        project_id: &str,
        job_id: &str,
        done: u64,
        total: u64,
        secs_left: Option<u64>,
    ) {
        if self.render_is_shown(project_id, job_id)
            && let Some(render) = &mut self.state.voice.active_render
        {
            render.set_frames(done, total, secs_left);
        }
    }

    /// A render ended. Only its own end changes what the window shows of a render that goes on. A
    /// saved film plays over the window when it is a final one or one the person started; an
    /// agent's draft only leaves its short notice.
    pub(super) fn take_render_end(
        &mut self,
        project_id: &str,
        job_id: &str,
        outcome: RenderOutcome,
        cx: &mut Context<Self>,
    ) {
        let mut watched = false;
        if self.render_is_shown(project_id, job_id) {
            watched = self.saving_render().is_some();
            self.state.voice.active_render = None;
        }
        let here = self.render_is_here(project_id);
        // Another render of this video goes on: its progress stays on screen.
        let goes_on = here && self.state.voice.active_render.is_some();
        let here = here && !goes_on;
        if here {
            self.state.render_failed = None;
        }
        match outcome {
            RenderOutcome::Saved(card) => {
                self.state.status_flash = Some(match &card {
                    Some(card) => format!("Render finished: {}", card.path),
                    None => "Render finished.".to_string(),
                });
                if let Some(card) = card.filter(|card| here && (card.is_final || watched)) {
                    self.state.render_done = Some(card);
                    self.play_from_start(cx);
                }
            }
            RenderOutcome::Failed(card) => {
                self.state.status_flash = Some(format!("Render failed: {}", card.detail));
                if !goes_on {
                    self.state.render_failed = Some(card);
                }
            }
            RenderOutcome::Canceled if here => {
                self.state.status_flash = Some("Render canceled.".to_string());
            }
            RenderOutcome::Canceled => {}
        }
    }

    /// Stops the render the window shows. False when it shows none.
    pub(super) fn stop_saving(&mut self) -> bool {
        let Some(render) = self.state.voice.active_render.take() else {
            return false;
        };
        self.state.status_flash = Some("Stopped saving.".to_string());
        self.send_bridge_cmd(UiCommand::CancelRender {
            job_id: render.job_id,
            project_id: self.state.project.id.clone(),
        });
        true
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
    use std::sync::Arc;

    use kino_agent::AgentService;
    use serde_json::json;

    use super::film_grown;
    use crate::fixtures::fixture;
    use crate::live_bridge::LiveDesktopBridge;
    use crate::shell::KinoWorkspaceView;
    use crate::state::{ActiveRender, AppScreen, AppState, StageMode};
    use crate::theme::BundledFonts;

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

    #[gpui::test]
    fn only_the_open_videos_render_ends_what_the_window_shows(cx: &mut gpui::TestAppContext) {
        let folder = std::env::temp_dir().join(format!("kino-render-end-{}", std::process::id()));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio rt");
        let mut config = kino_agent::ServiceConfig::new(&folder);
        config.no_outside = true;
        let service = Arc::new(AgentService::open(config).expect("service"));
        // A cancel names only its job, so the project comes from the job's record.
        let job = json!({ "id": "R-other", "projectId": "other", "status": "cancelled" });
        rt.block_on(service.render_jobs().write())
            .insert("R-other".to_string(), job);
        let (bridge, _commands) = LiveDesktopBridge::new_test_capture(service, rt.handle().clone());
        let mut state = AppState::demo_populated();
        state.screen = AppScreen::YourVideo;
        state.stage_mode = StageMode::Live;
        state.settings.reduce_motion = true;
        state.render_done = None;
        let mine = state.project.id.clone();
        state.voice.active_render = Some(ActiveRender {
            project_id: mine.clone(),
            takes_stage: true,
            ..ActiveRender::default()
        });
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut view =
                KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx);
            view.live_bridge = Some(bridge.clone());
            view
        });
        let mut hear = |event: serde_json::Value| {
            rt.block_on(bridge.hear(event));
            view.update(cx, |view, cx| {
                view.drain_live_events(cx);
                let state = &view.state;
                (
                    state.voice.active_render.is_some(),
                    state.render_done.is_some(),
                    state.open_render_failed().is_some(),
                )
            })
        };
        let done = |project: &str| json!({ "type": "render_completed", "projectId": project, "outputPath": "/x.mp4" });
        let failed = |project: &str| json!({ "type": "render_failed", "projectId": project, "error": "disk" });
        let still_saving = (true, false, false);
        assert_eq!(hear(done("other")), still_saving);
        assert_eq!(hear(failed("other")), still_saving);
        let canceled = json!({ "type": "render_cancelled", "jobId": "R-other" });
        assert_eq!(hear(canceled), still_saving);
        // An agent's draft of the same video ends beside the person's export.
        let queued = |job: &str, quality: &str| json!({ "type": "render_queued", "projectId": &mine, "jobId": job, "quality": quality });
        let ended = |job: &str, kind: &str| json!({ "type": kind, "projectId": &mine, "jobId": job, "outputPath": "/x.mp4" });
        assert_eq!(hear(queued("R-export", "final")), still_saving);
        for kind in ["render_completed", "render_failed", "render_cancelled"] {
            assert_eq!(hear(ended("R-draft", kind)), still_saving, "{kind}");
        }
        // The person started this one, so its film is shown when it is done.
        let last = ended("R-export", "render_completed");
        assert_eq!(hear(last), (false, true, false));
        let _ = std::fs::remove_dir_all(folder);
    }
}
