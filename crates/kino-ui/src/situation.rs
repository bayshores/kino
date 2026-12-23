//! What goes on in the app, read from the state in one place.
//!
//! `situation_of` says what goes on in the open video as one `Situation`: the first that holds of
//! a question, a problem, a pause, saving, waiting for the person, working and rest. Whatever
//! shows it (the light, the big lettering, the state line of the side panel) only reads that
//! answer, so two of them never say different things. `mood_of` turns it, or the page on screen,
//! into where the light lies, and `MoodHold` keeps that steady between two steps of an agent.

use std::time::{Duration, Instant};

use crate::panel_problem::{failed_agents, problem_of};
use crate::panel_team::agents_at_work;
use crate::state::{AppScreen, AppState, DecisionKind, StageMode};

/// What goes on in the open video.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Situation {
    /// The agent asked something and waits for the answer.
    Asks(DecisionKind),
    /// Something went wrong; the side panel shows it with its fixes.
    Problem,
    /// The person paused the agent.
    Paused,
    /// The film is being saved.
    Saving,
    /// The film was just saved and plays.
    Saved,
    /// The plan is ready to read.
    PlanReady,
    /// The agent needs a file, a permission or a sign-in.
    NeedsSomething,
    Working(Work),
    /// The team ended, and this many of its agents did not finish.
    TeamFailed(usize),
    /// Nothing is in the video yet.
    Empty,
    /// The cut is ready.
    Ready,
}

/// What the agents work on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    /// So many agents at once (two or more).
    Team(usize),
    Sound,
    /// Shots are still being laid out.
    Draft,
    Cut,
}

/// What goes on in the open video now.
pub fn situation_of(state: &AppState) -> Situation {
    if let StageMode::Decision(kind) = state.stage_mode {
        return Situation::Asks(kind);
    }
    if problem_of(state).is_some() {
        return Situation::Problem;
    }
    if state.held {
        return Situation::Paused;
    }
    if state.voice.active_render.is_some() {
        return Situation::Saving;
    }
    if just_saved(state) {
        return Situation::Saved;
    }
    // Before "working": an agent that waits for an answer still counts as at work.
    let plan = state.plan_progress.as_ref();
    if plan.is_some_and(|plan| plan.total > 0 && plan.awaiting_approval) {
        return Situation::PlanReady;
    }
    if state.needs_items.iter().any(|need| !need.elsewhere)
        || (state.notes_view.needs.iter()).any(|need| need.answered.is_none())
    {
        return Situation::NeedsSomething;
    }
    if let Some(work) = work_of(state) {
        return Situation::Working(work);
    }
    match failed_agents(state) {
        0 if state.video_empty() => Situation::Empty,
        0 => Situation::Ready,
        failed => Situation::TeamFailed(failed),
    }
}

/// Whether the film that was just saved is on the stage. It stays there until it is closed, also
/// when a problem or a pause is what goes on.
pub(crate) fn just_saved(state: &AppState) -> bool {
    state.render_done.is_some() && state.voice.active_render.is_none() && state.stage_shows_video()
}

fn work_of(state: &AppState) -> Option<Work> {
    let team = agents_at_work(state);
    if team == 0 && !state.voice.working {
        return None;
    }
    Some(if team > 1 {
        Work::Team(team)
    } else if works_on_sound(state) {
        Work::Sound
    } else if state.stage_awaiting_visuals() || state.scenes.iter().any(|scene| scene.empty) {
        Work::Draft
    } else {
        Work::Cut
    })
}

/// The running step (or, between calls, the phase line) names sound or music.
fn works_on_sound(state: &AppState) -> bool {
    const WORDS: [&str; 11] = [
        "sound",
        "sounds",
        "soundtrack",
        "music",
        "song",
        "songs",
        "audio",
        "sfx",
        "mix",
        "mixing",
        "voiceover",
    ];
    let says = |text: &str| {
        text.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|w| WORDS.iter().any(|known| w.eq_ignore_ascii_case(known)))
    };
    let mut running = state.live_steps.iter().filter(|s| !s.done).peekable();
    if running.peek().is_some() {
        return running.any(|s| says(&s.summary) || says(&s.detail));
    }
    says(&state.voice.work_phase) || says(&state.voice.headline)
}

/// What the light says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mood {
    /// Home, with the prompt.
    Home,
    /// Home with the projects lined up.
    Line,
    /// Home with the tools open.
    Tools,
    /// The agent works and the video has no picture yet.
    Draft,
    /// The agent edits.
    Cut,
    /// Several agents edit.
    Team,
    /// The agent works on the sound.
    Mix,
    /// The person picks one of several pictures.
    Pick,
    /// The person's answer or first note is awaited.
    Wait,
    /// The film is being saved.
    Save,
    /// The cut is ready, or the film is saved.
    Done,
    /// Something went wrong.
    Stop,
    /// Settings.
    Set,
    /// The film plays over the full window.
    Play,
}

impl Mood {
    pub const ALL: [Self; 14] = [
        Self::Home,
        Self::Line,
        Self::Tools,
        Self::Draft,
        Self::Cut,
        Self::Team,
        Self::Mix,
        Self::Pick,
        Self::Wait,
        Self::Save,
        Self::Done,
        Self::Stop,
        Self::Set,
        Self::Play,
    ];
}

/// The mood for the page on screen, or for what goes on in the open video.
pub fn mood_of(state: &AppState) -> Mood {
    match state.screen {
        AppScreen::Settings(_) => return Mood::Set,
        AppScreen::Projects => return Mood::Line,
        AppScreen::YourVideo => {}
    }
    if state.stage_mode == StageMode::NewVideo {
        return if state.tools_open {
            Mood::Tools
        } else if state.home_vault_open {
            Mood::Line
        } else {
            Mood::Home
        };
    }
    let situation = situation_of(state);
    if state.playing && state.stage_shows_video() && !matches!(situation, Situation::Asks(_)) {
        return Mood::Play;
    }
    match situation {
        Situation::Asks(
            DecisionKind::Pick
            | DecisionKind::Variants
            | DecisionKind::Judge
            | DecisionKind::TrySketch,
        ) => Mood::Pick,
        Situation::Asks(
            DecisionKind::Stop | DecisionKind::Approval | DecisionKind::TryQuestion,
        )
        | Situation::Paused
        | Situation::PlanReady
        | Situation::NeedsSomething
        | Situation::Empty => Mood::Wait,
        Situation::Problem | Situation::TeamFailed(_) => Mood::Stop,
        Situation::Saving => Mood::Save,
        Situation::Saved | Situation::Ready => Mood::Done,
        Situation::Working(Work::Team(_)) => Mood::Team,
        Situation::Working(Work::Sound) => Mood::Mix,
        Situation::Working(Work::Draft) => Mood::Draft,
        Situation::Working(Work::Cut) => Mood::Cut,
    }
}

/// The mood on screen: `mood_of`, without the short changes between two steps of an agent.
pub fn shown_mood(state: &AppState) -> Mood {
    state.shown_mood.unwrap_or_else(|| mood_of(state))
}

/// Keeps the mood on screen steady. An agent goes from step to step with short gaps, in which
/// the video looks finished or empty for a moment; a mood that comes from the agent has to last
/// `MoodHold::WAIT` before it shows. What the person does shows at once.
#[derive(Default)]
pub struct MoodHold {
    /// The project and the mood on screen.
    shown: Option<(String, Mood)>,
    next: Option<(Mood, Instant)>,
}

impl MoodHold {
    pub const WAIT: Duration = Duration::from_millis(900);

    /// The mood to show now, and how long until the next one may show.
    pub fn step(&mut self, project: &str, mood: Mood, now: Instant) -> (Mood, Option<Duration>) {
        let by_agent = |mood: Mood| {
            matches!(
                mood,
                Mood::Draft | Mood::Cut | Mood::Team | Mood::Mix | Mood::Wait | Mood::Done
            )
        };
        if let Some((of, shown)) = &self.shown
            && of == project
            && *shown != mood
            && by_agent(*shown)
            && by_agent(mood)
        {
            let since = match self.next {
                Some((next, since)) if next == mood => since,
                _ => now,
            };
            self.next = Some((mood, since));
            let waited = now.saturating_duration_since(since);
            if waited < Self::WAIT {
                return (*shown, Some(Self::WAIT - waited));
            }
        }
        self.next = None;
        if self
            .shown
            .as_ref()
            .is_none_or(|(of, was)| of != project || *was != mood)
        {
            self.shown = Some((project.to_string(), mood));
        }
        (mood, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{
        ActiveRender, OpenVideo, RenderDoneCard, RenderFailedCard, SettingsSection, WorkStep,
    };
    use kino_agent::swarm::{SwarmSession, SwarmWorkerState, SwarmWorkerStatus};

    #[test]
    fn the_mood_follows_what_the_app_really_does() {
        type Case = (&'static str, Mood, fn(&mut AppState));
        fn step(s: &mut AppState, words: &str, done: bool) {
            s.voice.working = true;
            s.live_steps.push(WorkStep {
                summary: words.into(),
                done,
                ..Default::default()
            });
        }
        let cases: [Case; 18] = [
            ("idle with a cut", Mood::Done, |_| {}),
            ("settings", Mood::Set, |s| {
                s.screen = AppScreen::Settings(SettingsSection::General);
            }),
            ("home", Mood::Home, |s| s.stage_mode = StageMode::NewVideo),
            ("home with projects open", Mood::Line, |s| {
                s.stage_mode = StageMode::NewVideo;
                s.home_vault_open = true;
            }),
            ("no picture yet", Mood::Draft, |s| {
                s.layers.clear();
                step(s, "Editing", false);
            }),
            ("editing", Mood::Cut, |s| step(s, "Editing", false)),
            ("sound", Mood::Mix, |s| {
                step(s, "Measuring soundtrack", false);
            }),
            ("a finished sound step", Mood::Cut, |s| {
                step(s, "Soundtrack", true);
                step(s, "Editing", false);
            }),
            ("a team", Mood::Team, |s| {
                s.swarm_session = Some(swarm(SwarmWorkerStatus::Running));
            }),
            ("a team that failed", Mood::Stop, |s| {
                s.swarm_session = Some(swarm(SwarmWorkerStatus::Failed));
            }),
            ("paused", Mood::Wait, |s| {
                step(s, "Editing", false);
                s.held = true;
            }),
            ("one agent of a team", Mood::Cut, |s| {
                let mut team = swarm(SwarmWorkerStatus::Running);
                team.workers[0].status = SwarmWorkerStatus::Failed;
                s.swarm_session = Some(team);
            }),
            ("a question", Mood::Wait, |s| {
                s.stage_mode = StageMode::Decision(DecisionKind::TryQuestion);
            }),
            ("a pick that plays", Mood::Pick, |s| {
                s.stage_mode = StageMode::Decision(DecisionKind::Pick);
                s.playing = true;
            }),
            ("saving", Mood::Save, |s| {
                s.voice.active_render = Some(ActiveRender {
                    format_label: "MP4".into(),
                    progress_pct: 4,
                    ..ActiveRender::default()
                });
            }),
            ("saved", Mood::Done, |s| {
                step(s, "Editing", false);
                s.render_done = Some(RenderDoneCard::new("/none.mp4".into(), None, None));
            }),
            ("the render failed", Mood::Stop, |s| {
                s.render_failed = Some(RenderFailedCard::new(&s.project.id, "disk full"));
            }),
            ("playing", Mood::Play, |s| s.playing = true),
        ];
        for (name, mood, change) in cases {
            let mut state = AppState::demo_populated();
            state.needs_items.clear();
            state.crew.clear();
            state.video = OpenVideo {
                playing: false,
                voice: Default::default(),
                live_steps: Vec::new(),
                notes_view: Default::default(),
                plan_progress: None,
                ..state.video
            };
            change(&mut state);
            assert_eq!(mood_of(&state), mood, "{name}");
        }
    }

    #[test]
    fn a_mood_from_the_agent_has_to_last_before_it_shows() {
        let start = crate::motion::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut hold = MoodHold::default();
        assert_eq!(hold.step("a", Mood::Draft, at(0)), (Mood::Draft, None));
        // A gap between two steps never shows.
        assert_eq!(hold.step("a", Mood::Done, at(100)).0, Mood::Draft);
        assert_eq!(hold.step("a", Mood::Draft, at(400)), (Mood::Draft, None));
        assert_eq!(hold.step("a", Mood::Done, at(1100)).0, Mood::Draft);
        assert_eq!(hold.step("a", Mood::Done, at(2100)), (Mood::Done, None));
        // A question, and another project, show at once.
        assert_eq!(hold.step("a", Mood::Pick, at(2110)), (Mood::Pick, None));
        assert_eq!(hold.step("b", Mood::Cut, at(2120)), (Mood::Cut, None));
    }

    fn swarm(status: SwarmWorkerStatus) -> SwarmSession {
        let worker: SwarmWorkerState = serde_json::from_value(serde_json::json!({
            "spec": { "id": "w", "role": "Edit", "provider": "codex", "focus": "" },
            "agentName": "Agent 1",
            "status": status,
        }))
        .expect("worker");
        SwarmSession {
            id: "s".into(),
            project_id: "p".into(),
            goal: String::new(),
            created_at: String::new(),
            workers: vec![worker.clone(), worker],
        }
    }
}
