//! Picking one of a few versions the agent made: which clips are read, which one plays on the big
//! picture, and how one picture there dissolves into the next. How the choices look is in
//! `stage_choices.rs`.

use std::sync::Arc;
use std::time::Duration;

use gpui::{Context, IntoElement, RenderImage, Task, Window};

use super::KinoWorkspaceView;
use crate::choice_clips::{ChoiceClips, ChoiceFrame};
use crate::motion::{MotionSpec, SoftValue, now};
use crate::stage_choices::ChoiceParts;
use crate::state::DecisionTarget;
use crate::theme::KinoTheme;

const DISSOLVE: Duration = Duration::from_millis(400);

/// What the window keeps while the agent asks for a pick.
pub(super) struct ChoiceView {
    round: Option<DecisionTarget>,
    clips: Option<ChoiceClips>,
    task: Option<Task<()>>,
    /// One place per choice; the outer `None` is a choice that has no clip.
    pictures: Vec<Option<Option<Arc<RenderImage>>>>,
    /// The choice to play as soon as the window is in front.
    wants: Option<usize>,
    /// A choice is on the big picture, not the film.
    on_stage: bool,
    /// 1 = the choices stand where the row and the timeline were.
    shown: SoftValue,
    /// The picture that leaves the stage, over the one that came.
    leaving: Option<(Arc<RenderImage>, SoftValue)>,
}

impl ChoiceView {
    pub fn new(picking: bool) -> Self {
        Self {
            round: None,
            clips: None,
            task: None,
            pictures: Vec::new(),
            wants: None,
            on_stage: false,
            shown: SoftValue::fade(if picking { 1.0 } else { 0.0 }, MotionSpec::REVEAL),
            leaving: None,
        }
    }
}

impl KinoWorkspaceView {
    /// Starts and ends the reading of a round's clips. Called on every draw of the window.
    pub(super) fn aim_choices(
        &mut self,
        window: &mut Window,
        reduce_motion: bool,
        cx: &mut Context<Self>,
    ) {
        let picking = self.state.picks_on_film() && self.video_on_screen();
        let decision = self.state.decision.as_ref().filter(|_| picking);
        let round = decision.map(|decision| decision.target.clone());
        if round != self.choices.round {
            self.choices.clips = None;
            self.choices.task = None;
            self.choices.wants = decision.map(|decision| decision.watched_index);
            let letters: Vec<char> = decision
                .map(|decision| decision.options.iter().map(|o| o.letter).collect())
                .unwrap_or_default();
            self.choices.pictures.clear();
            if let (Some(round), Some(bridge)) = (&round, &self.live_bridge) {
                let folder = kino_agent::try_clips::clips_dir(
                    &bridge.service().config().data_dir,
                    &round.project_id,
                );
                let files: Vec<_> = letters
                    .iter()
                    .map(|letter| {
                        folder.join(kino_agent::try_clips::clip_name(
                            &round.item_id,
                            &letter.to_string(),
                        ))
                    })
                    .collect();
                self.choices.pictures = files.iter().map(|f| f.is_file().then_some(None)).collect();
                let (clips, mut frames) = ChoiceClips::start(files);
                self.choices.clips = Some(clips);
                self.choices.task = Some(cx.spawn(async move |weak, cx| {
                    while let Some(frame) = frames.recv().await {
                        let alive = weak.update(cx, |view, cx| {
                            view.take_choice_frame(frame);
                            cx.notify();
                        });
                        if alive.is_err() {
                            break;
                        }
                    }
                }));
            } else if round.is_some() {
                self.choices.pictures = (0..letters.len())
                    .map(|index| crate::fixtures::fixture_choice_picture(index).map(Some))
                    .collect();
            }
            if round.is_none() {
                // The film's own frame takes the big picture back.
                self.shown.last_ask = None;
            }
            self.choices.round = round;
        }
        if let Some(clips) = &self.choices.clips {
            if !self.window_active {
                clips.stop();
            } else if let Some(index) = self.choices.wants.take() {
                clips.play(index, reduce_motion);
            }
        }
        self.choices
            .shown
            .set(if picking { 1.0 } else { 0.0 }, now());
        self.choices.shown.sample(window, reduce_motion);
        if let Some((_, share)) = &mut self.choices.leaving
            && share.sample(window, reduce_motion) <= 0.004
        {
            self.choices.leaving = None;
        }
    }

    /// The pointer came over a choice: it plays on the big picture.
    pub(super) fn watch_choice(&mut self, index: usize) {
        let Some(decision) = &mut self.state.decision else {
            return;
        };
        if index >= decision.options.len() {
            return;
        }
        let same = std::mem::replace(&mut decision.watched_index, index) == index;
        if self.choices.clips.is_some() {
            self.choices.wants = Some(index);
        } else if let Some(Some(picture)) = self.choices.pictures.get(index).filter(|_| !same) {
            let picture = picture.clone();
            self.dissolve_stage();
            self.show_stage_image(picture);
            self.choices.on_stage = true;
        }
    }

    fn take_choice_frame(&mut self, frame: ChoiceFrame) {
        match frame {
            ChoiceFrame::Small(index, image) => {
                if let Some(place) = self.choices.pictures.get_mut(index) {
                    *place = Some(Some(image));
                }
            }
            ChoiceFrame::Large {
                index,
                first,
                image,
            } => {
                let watched = self.state.decision.as_ref().map(|d| d.watched_index);
                if watched != Some(index) || !self.state.picks_on_film() {
                    return;
                }
                if first {
                    self.dissolve_stage();
                }
                self.choices.on_stage = true;
                self.show_stage_image(Some(image));
            }
        }
    }

    /// Keeps the picture on the stage for a moment, over the one that is shown next.
    fn dissolve_stage(&mut self) {
        let Some(old) = self.stage_picture() else {
            return;
        };
        let mut share = SoftValue::fade(1.0, DISSOLVE);
        share.set(0.0, now());
        self.choices.leaving = Some((old, share));
    }

    /// The film's own frame was drawn; it takes the big picture back from a choice.
    pub(super) fn film_is_back(&mut self) {
        if std::mem::take(&mut self.choices.on_stage) {
            self.dissolve_stage();
        }
    }

    /// A choice has the big picture: the film's frame is not asked for.
    pub(super) fn choice_on_stage(&self) -> bool {
        self.choices.on_stage && self.choices.round.is_some()
    }

    /// The picture that leaves the stage and how much of it is left.
    pub(super) fn leaving_picture(&self) -> Option<(Arc<RenderImage>, f32)> {
        self.choices
            .leaving
            .as_ref()
            .map(|(old, share)| (old.clone(), share.value_at(now())))
    }

    pub(super) fn choices_shown(&self) -> f32 {
        self.choices.shown.value_at(now())
    }

    /// The choices over the transport row's and the timeline's place.
    pub(super) fn film_choices(
        &self,
        theme: &KinoTheme,
        (w, h): (f32, f32),
    ) -> impl IntoElement + use<> {
        let picking = self.choices.round.is_some();
        let panel_shut = !self.state.drawer_open;
        let parts = self
            .state
            .decision
            .clone()
            .filter(|_| picking)
            .map(|decision| ChoiceParts {
                decision,
                pictures: self.choices.pictures.clone(),
                ask_here: panel_shut,
            });
        let (theme, handler) = (*theme, self.stage_event_handler());
        crate::motion::presence_keep("film-choices", parts, move |parts, t| {
            let t = ((t - 0.4) / 0.6).max(0.0);
            crate::stage_choices::choices(&parts, &theme, (w, h), t, &handler)
        })
        .durations(MotionSpec::REVEAL, MotionSpec::LEAVE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AppScreen;
    use crate::theme::BundledFonts;

    /// A choice plays many large pictures while the film's own frame is not drawn: only the ones
    /// on screen may stay in memory.
    #[gpui::test]
    fn a_choice_that_plays_holds_only_the_pictures_on_screen(cx: &mut gpui::TestAppContext) {
        cx.update(super::super::register_workspace_keybindings);
        let mut state = crate::fixtures::fixture("pick").expect("fixture");
        state.settings.reduce_motion = true;
        assert!(state.screen == AppScreen::YourVideo && state.picks_on_film());
        let index = state.decision.as_ref().expect("a choice").watched_index;
        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
        });
        let mut made = Vec::new();
        for frame in 0..30 {
            let image = crate::shell::rgba_to_render_image(2, 2, &[frame; 16]).expect("a picture");
            made.push(Arc::downgrade(&image));
            view.update(cx, |view, cx| {
                view.take_choice_frame(ChoiceFrame::Large {
                    index,
                    first: frame == 0,
                    image,
                });
                cx.notify();
            });
            cx.run_until_parked();
        }
        let held = made.iter().filter(|image| image.strong_count() > 0).count();
        assert!(held <= 2, "{held} of 30 pictures are still in memory");
    }
}
