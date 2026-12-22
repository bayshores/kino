//! The storyboard an agent saves before it cuts the shared 16 s software trailer: four clips of
//! the test pool and an end card. Shared by the unit and the integration test of that trailer.

use serde_json::{Value, json};

/// The edit an agent sends for it: the video's length, then its shots. The song is picked with the
/// cut, so the board names none.
pub fn storyboard_ops(title: &str) -> Value {
    let shot = |cue: f64, dur: f64, clip: &str, crop: &str, why: &str| {
        json!({ "cue": cue, "dur": dur, "pacing": "free", "media": clip, "in": 1.0, "crop": crop,
            "subject": "none", "follow": "steady", "text": "none", "sound": "none", "why": why })
    };
    let mut end = json!({ "cue": 13.0, "dur": 3.0, "pacing": "free", "sound": "none",
        "text": { "text": title }, "why": "the name to remember" });
    for field in ["media", "in", "crop", "subject", "follow"] {
        end[field] = json!("none");
    }
    // The checkpoint refuses a board whose hook and payoff are both plain cuts.
    end["move"] = json!({ "kind": "type", "name": "logo-settle", "ref": "agent-launch@50.4" });
    json!([
        { "op": "update_scene", "properties": { "duration": 16.0 } },
        { "op": "board", "music": "none", "shots": [
            shot(0.0, 2.5, "workspace.mp4", "whole", "the team at work, before"),
            shot(2.5, 4.5, "dashboard.mp4", "whole", "the product answers"),
            shot(7.0, 2.0, "founder.mp4", "whole", "who it is for"),
            shot(9.0, 4.0, "detail.mp4", "whole", "the detail that proves it"),
            end,
        ] },
    ])
}
