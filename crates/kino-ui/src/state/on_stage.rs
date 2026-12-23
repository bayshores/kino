//! What has the stage: the video, a question, or the web page kino films.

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
        self.stage_mode == StageMode::Live || self.asks_in_panel() || self.picks_on_film()
    }

    /// True while the person picks one of a few made versions: they stand under the film, and the
    /// one under the pointer plays on it.
    pub fn picks_on_film(&self) -> bool {
        matches!(
            self.stage_mode,
            StageMode::Decision(DecisionKind::TrySketch | DecisionKind::Variants)
        ) && self
            .decision
            .as_ref()
            .is_some_and(|decision| !decision.options.is_empty())
    }

    /// True while kino films a web page for this video: the page has the film's place. A pick
    /// the agent waits for comes first.
    pub fn films_on_stage(&self) -> bool {
        self.filming.is_some() && self.video_on_screen() && !self.picks_on_film()
    }

    /// True when a video and its controls are showing, not Home or Settings.
    pub fn video_on_screen(&self) -> bool {
        self.screen == AppScreen::YourVideo && self.stage_mode != StageMode::NewVideo
    }

    /// What kino films while the person looks at something else.
    pub fn films_out_of_sight(&self) -> Option<&FilmedVideo> {
        let here = self.filming.is_some() && self.video_on_screen();
        self.filmed_video.as_ref().filter(|_| !here)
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
