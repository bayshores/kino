//! The big lettering as a moment over the stage: when something new begins, its word draws itself
//! in over the middle of the stage, stays a breath and fades. It never stands anywhere for good.

use std::time::{Duration, Instant};

use gpui::{Div, div, prelude::*, px};

use crate::drawer::{film_has_stage, status_word};
use crate::lettering::{Ink, Word, render_word, word_height};
use crate::situation::{Mood, shown_mood};
use crate::state::{AppScreen, AppState, OverlayState, StageMode};

/// How long a word is on the stage before it fades: 1.2 s to draw itself in, then a breath.
pub const WORD_STAYS: Duration = Duration::from_millis(2300);
/// How long a word fades in and out.
pub const WORD_IN: Duration = Duration::from_millis(550);
pub const WORD_OUT: Duration = Duration::from_millis(900);
/// The same word plays again only after this long, however often the agent stops and goes on.
const WORD_AGAIN: Duration = Duration::from_secs(300);

/// Which words played already, and the one that stands for what goes on now.
#[derive(Default)]
pub struct WordsSaid {
    project: Option<String>,
    now: Option<Word>,
    /// An agent worked, or a film was saved, since the project was opened.
    worked: bool,
    said: Vec<(Word, Instant)>,
}

impl WordsSaid {
    /// A word may play over the stage: nothing plays, asks or covers it.
    pub fn may_show(state: &AppState) -> bool {
        state.screen == AppScreen::YourVideo
            && state.stage_mode == StageMode::Live
            && matches!(state.overlay, OverlayState::None)
            && !state.playing
            && !state.held
            && !film_has_stage(state)
            && !state.films_on_stage()
    }

    /// The word to play now, when what goes on has just become something else. Opening a project
    /// plays nothing, also while its video and chat still load: how work ended is news only after
    /// work was seen.
    pub fn step(&mut self, state: &AppState, now: Instant) -> Option<Word> {
        let word = status_word(state).0;
        let works = is_work(shown_mood(state));
        if self.project.as_ref() != Some(&state.project.id) {
            *self = Self {
                project: Some(state.project.id.clone()),
                now: Some(word),
                worked: works,
                said: Vec::new(),
            };
            return None;
        }
        self.worked |= works;
        if self.now == Some(word) {
            return None;
        }
        self.now = Some(word);
        self.said
            .retain(|(_, at)| now.saturating_duration_since(*at) < WORD_AGAIN);
        if !self.worked || !Self::may_show(state) || self.said.iter().any(|(said, _)| *said == word)
        {
            return None;
        }
        self.said.push((word, now));
        Some(word)
    }
}

/// Whether something is being made right now. Home and Settings are not work, though they have a
/// word too.
fn is_work(mood: Mood) -> bool {
    matches!(
        mood,
        Mood::Draft | Mood::Cut | Mood::Team | Mood::Mix | Mood::Save
    )
}

/// `word` over the middle of a stage of `w` x `h`, `t` of the way in. Its shade has no edge.
/// `dark` is false over the light desk of a video with no picture yet.
pub fn render_stage_word(word: Word, ink: Ink, (w, h): (f32, f32), dark: bool, t: f32) -> Div {
    // Every word gets about the same area, whatever its shape.
    let shape = word_height(word, 1.0);
    let word_w = (w * h * 0.13 / shape)
        .sqrt()
        .min(w * 0.62)
        .min(h * 0.6 / shape);
    let word_h = word_height(word, word_w);
    let (shade_w, shade_h) = (word_w * 2.1, word_h * 2.6);
    let (ink, shade) = if dark {
        (ink, gpui::black())
    } else {
        (ink.on_light(), gpui::white())
    };
    div()
        .absolute()
        .left(px((w - shade_w) / 2.0))
        .top(px((h - shade_h) / 2.0))
        .w(px(shade_w))
        .h(px(shade_h))
        .opacity(t)
        .flex()
        .items_center()
        .justify_center()
        .child(crate::cinema::soft_shade(shade, 0.86))
        .child(render_word("stage-word", word, word_w, ink, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::fixture;

    #[test]
    fn a_word_plays_once_when_the_work_changes_and_never_on_opening() {
        let start = crate::motion::now();
        let mut state = fixture("cutting").expect("fixture");
        state.held = false;
        state.playing = false;
        state.stage_mode = StageMode::Live;
        state.overlay = OverlayState::None;
        let mut words = WordsSaid::default();
        let mut step = |state: &mut AppState, mood, secs| {
            state.shown_mood = Some(mood);
            words.step(state, start + Duration::from_secs(secs))
        };
        assert_eq!(step(&mut state, Mood::Home, 0), None);
        assert_eq!(step(&mut state, Mood::Wait, 0), None);
        assert_eq!(step(&mut state, Mood::Done, 0), None, "the video loaded");
        assert_eq!(step(&mut state, Mood::Cut, 1), Some(Word::CuttingItUp));
        assert_eq!(step(&mut state, Mood::Cut, 2), None);
        assert_eq!(step(&mut state, Mood::Mix, 3), Some(Word::MixingItUp));
        assert_eq!(step(&mut state, Mood::Cut, 4), None, "said a moment ago");
        assert_eq!(step(&mut state, Mood::Mix, 400), Some(Word::MixingItUp));
        let done = step(&mut state, Mood::Done, 401);
        assert_eq!(done, Some(Word::WatchThis));
        state.playing = true;
        assert_eq!(step(&mut state, Mood::Cut, 900), None, "the film plays");
        // Opened from Home while its agent already cuts: the end of that work is news.
        state.playing = false;
        state.project.id = "another".into();
        assert_eq!(step(&mut state, Mood::Home, 1000), None);
        assert_eq!(step(&mut state, Mood::Cut, 1001), None);
        let done = step(&mut state, Mood::Done, 1002);
        assert_eq!(done, Some(Word::WatchThis));
    }

    /// A saved film keeps the stage until it is closed, also when there is a problem or a pause.
    #[test]
    fn no_word_plays_over_a_film_that_was_just_saved() {
        let start = crate::motion::now();
        let mut state = fixture("saving").expect("fixture");
        state.shown_mood = None;
        state.agent_missing = Some("Claude Code".into());
        let mut words = WordsSaid::default();
        assert_eq!(words.step(&state, start), None);
        let saved = fixture("saved").expect("fixture");
        state.voice = saved.voice.clone();
        state.render_done = saved.render_done;
        for (playing, secs) in [(true, 1), (false, 2)] {
            state.playing = playing;
            let word = words.step(&state, start + Duration::from_secs(secs));
            assert_eq!(word, None, "playing: {playing}");
        }
        state.held = true;
        assert!(film_has_stage(&state), "paused");
    }
}
