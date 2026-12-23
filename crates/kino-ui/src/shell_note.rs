use std::time::Instant;

/// A note for the agent.
pub(super) struct Note {
    /// The words as the person reads them in the chat.
    pub(super) text: String,
    /// The words as the agent gets them.
    pub(super) for_agent: String,
    pub(super) frame_time: Option<f64>,
    pub(super) range: Option<(f64, f64)>,
    /// The spot on the frame it is about, in the video's pixels.
    pub(super) spot: Option<(i64, i64)>,
    /// The pause of the camera from before this moment ends once the agent has the words.
    pub(super) go_on: Option<Instant>,
}

impl Note {
    pub(super) fn new(text: String, frame_time: Option<f64>) -> Self {
        Self {
            for_agent: text.clone(),
            text,
            frame_time,
            range: None,
            spot: None,
            go_on: None,
        }
    }
}
