//! What has the stage: the video, a question, or the page or app kino films.

use kino_agent::shoot_screen::ShootNow;
use serde::{Deserialize, Serialize};

use super::{AppScreen, AppState, DecisionKind, StageMode};

/// The one shoot there is, as a button that leads to it needs it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FilmedVideo {
    pub project: String,
    /// It waits for the person to sign in.
    pub signs_in: bool,
}

impl AppState {
    /// True while the stage shows the video itself. A question that only needs words or a yes
    /// is asked in the side panel, so the video stays; comparing two takes, the reference and the
    /// storyboard need the stage.
    pub fn stage_shows_video(&self) -> bool {
        self.stage_mode == StageMode::Live || self.asks_in_panel() || self.has_pick()
    }

    /// The agent waits for the person to pick one of a few made versions.
    fn has_pick(&self) -> bool {
        matches!(
            self.stage_mode,
            StageMode::Decision(DecisionKind::TrySketch | DecisionKind::Variants)
        ) && self
            .decision
            .as_ref()
            .is_some_and(|decision| !decision.options.is_empty())
    }

    /// True while the person picks one of a few made versions: they stand under the film, and the
    /// one under the pointer plays on it. The pick waits while the camera runs or the person signs
    /// in, because the buttons for those have the same place.
    pub fn picks_on_film(&self) -> bool {
        let shoot = self.filming.as_ref();
        self.has_pick() && shoot.is_none_or(|screen| screen.now == ShootNow::GettingReady)
    }

    /// True while the filming screen has the film's place.
    pub fn films_on_stage(&self) -> bool {
        self.film_moment().is_some()
    }

    /// True while the filming screen has the buttons that hold the agent and let it go on.
    pub fn steers_shoot(&self) -> bool {
        self.filming.is_some() && self.films_on_stage()
    }

    /// True while an agent works on the open video.
    pub fn any_agent_working(&self) -> bool {
        self.voice.working || self.crew.iter().any(|member| member.working)
    }

    /// True when a video and its controls are showing, not Home or Settings.
    pub fn video_on_screen(&self) -> bool {
        self.screen == AppScreen::YourVideo && self.stage_mode != StageMode::NewVideo
    }

    /// What kino films while the person looks at something else.
    pub fn films_out_of_sight(&self) -> Option<&FilmedVideo> {
        let here = |filmed: &FilmedVideo| filmed.project == self.project.id;
        let filmed = self.filmed_video.as_ref();
        filmed.filter(|filmed| !self.video_on_screen() || !here(filmed))
    }

    /// True while an open question is shown in the side panel, over the conversation.
    pub fn asks_in_panel(&self) -> bool {
        matches!(
            self.stage_mode,
            StageMode::Decision(
                DecisionKind::TryQuestion | DecisionKind::Stop | DecisionKind::Approval
            )
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pick_waits_while_the_camera_runs() {
        let pick = crate::fixtures::fixture("pick").expect("the fixture");
        assert!(pick.picks_on_film());
        let mut state = crate::fixtures::fixture("filming").expect("the fixture");
        (state.stage_mode, state.decision) = (pick.stage_mode, pick.decision.clone());
        assert!(state.films_on_stage() && !state.picks_on_film());
        state.filming.as_mut().expect("a shoot").now = ShootNow::GettingReady;
        assert!(!state.films_on_stage() && state.picks_on_film());
    }
}
