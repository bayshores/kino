//! Everything that belongs to the video on screen, as one value.

use serde::{Deserialize, Serialize};

use crate::state::{
    ActivityTurn, AppState, ChatMessage, DecisionPayload, MediaItem, NoteFile, NotesView,
    PinnedStageNote, PlanProgress, PointedTimelineItem, ProjectMeta, QualityCheck, QueuedChatItem,
    ReactionMark, ReferencePayload, RenderRecord, SceneSummary, StopCheckpoint, StoryboardShot,
    StudyingView, TimelineLayer, ViewerComment, VoiceState, WorkStep,
};

/// The open video: its parts, what its agents do and what the person points at in it. Opening
/// another video replaces the whole value ([`OpenVideo::opened`], [`OpenVideo::empty`]), so a new
/// field here needs no reset of its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenVideo {
    pub project: ProjectMeta,
    pub playing: bool,
    pub playhead_secs: f64,
    /// The video opened on the moment its Home picture shows: the first Play starts the film from
    /// the beginning.
    #[serde(default)]
    pub opened_on_picture: bool,
    /// The agent app (its name) the open video's last note did not find: nothing works on it.
    pub agent_missing: Option<String>,
    pub brief_summary: String,
    pub plan_steps: Vec<String>,
    /// The steps the agent has taken this turn, oldest first; the running one last.
    pub live_steps: Vec<WorkStep>,
    /// What the agent opened this turn, for the stage before the first picture; newest last.
    #[serde(default)]
    pub desk: Vec<crate::desk::DeskEntry>,
    pub plan_progress: Option<PlanProgress>,
    /// Step lists opened in full (a message id, or `LIVE_STEPS_ID`).
    pub open_steps: std::collections::HashSet<String>,
    pub layers: Vec<TimelineLayer>,
    /// The open video's spoken sentences (every scene), from the voices' kept transcripts.
    #[serde(default)]
    pub spoken: Vec<crate::lanes::SpokenLine>,
    /// The parts of the video the agents hold now (crew locks).
    #[serde(default)]
    pub held_parts: Vec<crate::lanes::HeldPart>,
    /// The shown scene's voice, captions, music and agent lanes, built with `layers`.
    #[serde(default)]
    pub lanes: crate::lanes::TimelineLanes,
    pub voice: VoiceState,
    pub chat_messages: Vec<ChatMessage>,
    /// Prompts waiting to run automatically after the current agent turn finishes.
    #[serde(default)]
    pub queued_messages: Vec<QueuedChatItem>,
    pub activity_turns: Vec<ActivityTurn>,
    /// What the agent studies now (found and saved references), shown in the activity view.
    pub studying: StudyingView,
    /// The open video's findings; `None` until this revision has been checked.
    pub checks: Option<Vec<QualityCheck>>,
    pub stops: Vec<StopCheckpoint>,
    pub media: Vec<MediaItem>,
    pub renders: Vec<RenderRecord>,
    pub decision: Option<DecisionPayload>,
    pub reference: Option<ReferencePayload>,
    pub storyboard: Vec<StoryboardShot>,
    /// Where the footage changes in a video built as one scene, in seconds.
    #[serde(default)]
    pub cuts: Vec<f64>,
    pub scenes: Vec<SceneSummary>,
    pub active_scene_index: usize,
    pub stage_notes: Vec<PinnedStageNote>,
    pub reactions: Vec<ReactionMark>,
    #[serde(default)]
    pub locked_beats: Vec<f64>,
    /// Note states, stopped edits and material needs in the chat view.
    #[serde(default)]
    pub notes_view: NotesView,
    pub viewer_comments: Vec<ViewerComment>,
    pub unread_changes_count: usize,
    /// The version the person last marked seen: later turns mark what they changed.
    #[serde(default)]
    pub seen_rev: u64,
    /// The turn the person is reviewing (`[` and `]` step through turns).
    #[serde(default)]
    pub reviewed_turn: Option<String>,
    /// The newest version follow mode already moved to.
    #[serde(default)]
    pub followed_rev: u64,
    /// Times in the shown scene the agent rendered to look at (reviewed or newest turn).
    #[serde(default)]
    pub looked_times: Vec<f64>,
    /// Layers or Film shots selected on the timeline for `Ask Agent`.
    #[serde(default)]
    pub pointed_items: Vec<PointedTimelineItem>,
    /// The time range the person pointed at on the timeline (start, end seconds); a note sent
    /// while it is up is about that range.
    #[serde(default)]
    pub pointed_range: Option<(f64, f64)>,
    /// The spot the person clicked on the frame while writing a frame note (0..1 of the
    /// picture's width and height); the note is pinned there.
    #[serde(default)]
    pub pointed_spot: Option<(f32, f32)>,
    /// Pasted files that go with the note being written.
    #[serde(default)]
    pub note_files: Vec<NoteFile>,
    /// Provider key that owns the active chat thread (synced from `ChatThread::app`).
    #[serde(default)]
    pub active_chat_provider: Option<String>,
    /// True when the active chat thread has a CLI resume session id.
    #[serde(default)]
    pub active_chat_has_session: bool,
    /// Total message count in the active chat thread.
    #[serde(default)]
    pub active_chat_message_count: usize,
    /// Active or most recent persisted swarm session for the open project.
    #[serde(default)]
    pub swarm_session: Option<kino_agent::swarm::SwarmSession>,
    /// Worker id currently expanded inside the compact live Swarm strip above chat.
    #[serde(default)]
    pub swarm_expanded_worker: Option<String>,
    /// Optional worker id targeted by the bottom chat composer (`None` steers all active agents).
    #[serde(default)]
    pub swarm_steer_target: Option<String>,
    /// kino films a page or an app for this video right now.
    #[serde(default)]
    pub filming: Option<kino_agent::shoot_screen::ShootScreen>,
    #[serde(default)]
    pub film_desk: crate::state::FilmDesk,
}

impl OpenVideo {
    /// No video is open.
    pub fn empty() -> Self {
        Self {
            project: ProjectMeta {
                id: String::new(),
                duration_secs: 0.0,
                rev: 0,
                updated_label: String::new(),
                ..ProjectMeta::default()
            },
            playing: false,
            playhead_secs: 0.0,
            opened_on_picture: false,
            agent_missing: None,
            brief_summary: String::new(),
            plan_steps: Vec::new(),
            live_steps: Vec::new(),
            desk: Vec::new(),
            plan_progress: None,
            open_steps: Default::default(),
            layers: Vec::new(),
            spoken: Vec::new(),
            held_parts: Vec::new(),
            lanes: Default::default(),
            voice: VoiceState {
                headline: "Ready when you are.".to_string(),
                ..VoiceState::default()
            },
            chat_messages: Vec::new(),
            queued_messages: Vec::new(),
            activity_turns: Vec::new(),
            studying: StudyingView::default(),
            checks: None,
            stops: Vec::new(),
            media: Vec::new(),
            renders: Vec::new(),
            decision: None,
            reference: None,
            storyboard: Vec::new(),
            cuts: Vec::new(),
            scenes: Vec::new(),
            active_scene_index: 0,
            stage_notes: Vec::new(),
            reactions: Vec::new(),
            locked_beats: Vec::new(),
            notes_view: NotesView::default(),
            viewer_comments: Vec::new(),
            unread_changes_count: 0,
            seen_rev: 0,
            reviewed_turn: None,
            followed_rev: 0,
            looked_times: Vec::new(),
            pointed_items: Vec::new(),
            pointed_range: None,
            pointed_spot: None,
            note_files: Vec::new(),
            active_chat_provider: None,
            active_chat_has_session: false,
            active_chat_message_count: 0,
            swarm_session: None,
            swarm_expanded_worker: None,
            swarm_steer_target: None,
            filming: None,
            film_desk: Default::default(),
        }
    }

    /// `project`, just opened: nothing in it counts as new, and the playhead is on the moment its
    /// Home picture shows.
    pub fn opened(project: ProjectMeta) -> Self {
        let rev = project.rev;
        let mut video = Self {
            project,
            seen_rev: rev,
            followed_rev: rev,
            ..Self::empty()
        };
        video.open_on_picture();
        video
    }

    /// Whether a layer or a Film shot is selected on the timeline.
    pub fn anything_selected(&self) -> bool {
        self.layers.iter().any(|l| l.selected) || self.storyboard.iter().any(|s| s.selected)
    }

    pub fn select_nothing(&mut self) {
        for layer in &mut self.layers {
            layer.selected = false;
        }
        for shot in &mut self.storyboard {
            shot.selected = false;
        }
    }

    /// Puts the playhead on the moment the video's Home picture shows.
    pub(crate) fn open_on_picture(&mut self) {
        let share = crate::projects::picture_share(&self.project.id);
        let length = self.project.duration_secs.max(0.0);
        self.playhead_secs = share.map_or(0.0, |share| share * length);
        self.opened_on_picture = self.playhead_secs > 0.0;
    }
}

/// The open video's parts read as the state's own: `state.layers` is `state.video.layers`.
impl std::ops::Deref for AppState {
    type Target = OpenVideo;

    fn deref(&self) -> &OpenVideo {
        &self.video
    }
}

impl std::ops::DerefMut for AppState {
    fn deref_mut(&mut self) -> &mut OpenVideo {
        &mut self.video
    }
}
