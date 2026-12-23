//! The person's view of the agent's turns, worked out from the turns the live sync brings:
//! which layers the agent changed since the person last looked (timeline marks and the "N new"
//! chip), the turn under review (`[` and `]` step through turns, a reviewed turn can be
//! reverted), the frames the agent looked at, and where follow mode takes the stage.
//!
//! Plain functions on `AppState`, so the window calls them after each sync and on each key.

use std::collections::HashSet;

use kino_schema::Document;

use crate::state::{ActivityTurn, AppState, DrawerTab};

/// Most look marks drawn on the timeline.
const MAX_LOOKED_MARKS: usize = 24;

/// A turn that changed the video and was later undone.
fn undone(turn: &ActivityTurn) -> bool {
    turn.after_rev > 0 && !turn.can_revert
}

/// Sets each timeline row's change mark, the "N new" count, the open turn under review and the
/// look marks of the shown scene. A reviewed turn that is gone ends the review.
pub fn refresh_marks(state: &mut AppState) {
    if let Some(id) = &state.reviewed_turn
        && !state.activity_turns.iter().any(|t| &t.id == id)
    {
        state.reviewed_turn = None;
    }
    let unread: HashSet<&str> = state
        .activity_turns
        .iter()
        .filter(|t| t.can_revert && t.after_rev > state.seen_rev)
        .flat_map(|t| t.changed_layer_ids.iter().map(String::as_str))
        .collect();
    let reviewed = state
        .reviewed_turn
        .as_ref()
        .and_then(|id| state.activity_turns.iter().find(|t| &t.id == id));
    let reviewed_ids: HashSet<&str> = reviewed
        .filter(|t| !undone(t))
        .map(|t| t.changed_layer_ids.iter().map(String::as_str).collect())
        .unwrap_or_default();

    // The looks of the reviewed turn, or else of the newest turn that looked.
    let scene_id = state
        .scenes
        .get(state.active_scene_index)
        .map(|s| s.id.as_str())
        .unwrap_or_default();
    let look_turn = reviewed.or_else(|| state.activity_turns.iter().find(|t| !t.looked.is_empty()));
    let mut looked_times: Vec<f64> = look_turn
        .map(|t| {
            t.looked
                .iter()
                .filter(|f| f.scene_id == scene_id)
                .map(|f| f.time_secs)
                .collect()
        })
        .unwrap_or_default();
    looked_times.sort_by(f64::total_cmp);
    looked_times.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
    looked_times.truncate(MAX_LOOKED_MARKS);

    let mut count = 0;
    let marks: Vec<bool> = state
        .layers
        .iter()
        .map(|layer| {
            let new = unread.contains(layer.id.as_str());
            count += usize::from(new);
            new || reviewed_ids.contains(layer.id.as_str())
        })
        .collect();
    for (layer, mark) in state.layers.iter_mut().zip(marks) {
        layer.changed = mark;
    }
    state.unread_changes_count = count;
    state.looked_times = looked_times;
    if let Some(id) = state.reviewed_turn.clone() {
        for turn in &mut state.activity_turns {
            if turn.id == id {
                turn.expanded = true;
            }
        }
    }
}

/// Marks everything up to the version on screen as seen: the change marks clear.
pub fn mark_seen(state: &mut AppState) {
    state.seen_rev = state.project.rev;
    refresh_marks(state);
}

/// Steps the review to an older (`older` true, `[`) or newer (`]`) turn. With no turn under
/// review, either key starts at the newest; `]` past the newest ends the review. Opens the
/// Activity view on it and returns where its first changed layer starts in the shown scene.
pub fn step_review(state: &mut AppState, older: bool) -> Option<f64> {
    let turns: Vec<&ActivityTurn> = state.activity_turns.iter().filter(|t| t.edited()).collect();
    if turns.is_empty() {
        return None;
    }
    // Turns are newest first.
    let at = state
        .reviewed_turn
        .as_ref()
        .and_then(|id| turns.iter().position(|t| &t.id == id));
    let next = match (at, older) {
        (None, _) => Some(0),
        (Some(i), true) => Some((i + 1).min(turns.len() - 1)),
        (Some(0), false) => None,
        (Some(i), false) => Some(i - 1),
    };
    let next = next.map(|i| turns[i].id.clone());
    state.reviewed_turn = next.clone();
    if state.reviewed_turn.is_some() {
        state.drawer_open = true;
        state.drawer_idle_rail = false;
        state.drawer_tab = DrawerTab::Activity;
    }
    refresh_marks(state);
    let turn = state
        .activity_turns
        .iter()
        .find(|t| Some(&t.id) == next.as_ref())?;
    turn.changed_layer_ids.iter().find_map(|id| {
        state
            .layers
            .iter()
            .find(|l| &l.id == id)
            .map(|l| l.start_secs)
    })
}

/// The turn under review, when it can still be reverted.
pub fn revertable_review(state: &AppState) -> Option<String> {
    let id = state.reviewed_turn.as_ref()?;
    state
        .activity_turns
        .iter()
        .find(|t| &t.id == id && t.can_revert)
        .map(|t| t.id.clone())
}

/// Where follow mode takes the stage: the scene, time and layer of the agent's newest save.
#[derive(Clone, Debug, PartialEq)]
pub struct FollowMove {
    pub scene_index: usize,
    pub time_secs: f64,
    pub layer_id: String,
}

/// The move for a save newer than the last one followed. Off, or while the video plays, it only
/// notes the save as followed, so turning follow on (or stopping) never jumps to an old change.
pub fn follow_move(state: &mut AppState, doc: &Document) -> Option<FollowMove> {
    let newest = state
        .activity_turns
        .iter()
        .find(|t| t.can_revert && !t.changed_layer_ids.is_empty())?;
    if newest.after_rev <= state.followed_rev {
        return None;
    }
    state.followed_rev = newest.after_rev;
    if !state.follow_agent || state.playing {
        return None;
    }
    newest.changed_layer_ids.iter().rev().find_map(|id| {
        doc.scenes
            .iter()
            .enumerate()
            .find_map(|(scene_index, scene)| {
                let layer = scene.layers.iter().find(|l| &l.id == id)?;
                Some(FollowMove {
                    scene_index,
                    time_secs: layer.media_start.clamp(0.0, scene.duration.max(0.0)),
                    layer_id: id.clone(),
                })
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::InspectedFrame;

    fn turn(id: &str, after_rev: u64, layers: &[&str], can_revert: bool) -> ActivityTurn {
        ActivityTurn {
            id: id.to_string(),
            number: 1,
            summary: String::new(),
            timestamp_label: String::new(),
            expanded: false,
            can_undo: false,
            calls: Vec::new(),
            can_revert,
            changed_layer_ids: layers.iter().map(|s| s.to_string()).collect(),
            after_rev,
            looked: Vec::new(),
        }
    }

    fn state_with_turns() -> AppState {
        let mut state = AppState::demo_populated();
        state.seen_rev = 10;
        state.project.rev = 14;
        state.activity_turns = vec![
            turn("T3", 14, &["l-title"], true),
            turn("T2", 12, &["l-rig"], false),
            turn("T1", 9, &["l-3d"], true),
        ];
        state
    }

    #[test]
    fn marks_layers_changed_since_seen_and_clears_them_when_seen() {
        let mut state = state_with_turns();
        refresh_marks(&mut state);
        let marked: Vec<&str> = state
            .layers
            .iter()
            .filter(|l| l.changed)
            .map(|l| l.id.as_str())
            .collect();
        // T2 was undone and T1 is older than the seen version.
        assert_eq!(marked, ["l-title"]);
        assert_eq!(state.unread_changes_count, 1);
        mark_seen(&mut state);
        assert_eq!(state.unread_changes_count, 0);
        assert!(state.layers.iter().all(|l| !l.changed));
    }

    #[test]
    fn brackets_step_through_turns_and_mark_the_reviewed_turn() {
        let mut state = state_with_turns();
        state.seen_rev = 14;
        assert_eq!(step_review(&mut state, true), Some(0.0));
        assert_eq!(state.reviewed_turn.as_deref(), Some("T3"));
        assert_eq!(state.drawer_tab, DrawerTab::Activity);
        step_review(&mut state, true);
        step_review(&mut state, true);
        assert_eq!(state.reviewed_turn.as_deref(), Some("T1"));
        assert_eq!(revertable_review(&state).as_deref(), Some("T1"));
        assert!(state.activity_turns[2].expanded);
        assert!(state.layers.iter().any(|l| l.id == "l-3d" && l.changed));
        step_review(&mut state, false);
        // The undone turn can be looked at but not reverted again.
        assert_eq!(revertable_review(&state), None);
        step_review(&mut state, false);
        step_review(&mut state, false);
        assert_eq!(state.reviewed_turn, None);
    }

    #[test]
    fn look_marks_come_from_the_newest_turn_that_looked_in_the_shown_scene() {
        let mut state = state_with_turns();
        let scene = state.scenes[0].id.clone();
        let frame = |t: f64, scene_id: &str| InspectedFrame {
            label: String::new(),
            time_secs: t,
            note: "sheet".to_string(),
            scene_id: scene_id.to_string(),
        };
        state.activity_turns[1].looked =
            vec![frame(2.0, &scene), frame(1.0, &scene), frame(5.0, "other")];
        refresh_marks(&mut state);
        assert_eq!(state.looked_times, [1.0, 2.0]);
    }

    #[test]
    fn follow_moves_once_per_new_save_and_never_while_off() {
        let mut doc = kino_schema::create_document();
        let mut scene_a = kino_schema::create_scene_with_id("s-a");
        scene_a.duration = 6.0;
        let mut scene_b = kino_schema::create_scene_with_id("s-b");
        scene_b.duration = 6.0;
        let mut layer = kino_schema::create_layer_with_id(kino_schema::LayerType::Text, "l-title");
        layer.media_start = 2.5;
        scene_b.layers.push(layer);
        doc.scenes = vec![scene_a, scene_b];

        let mut state = state_with_turns();
        state.followed_rev = 10;
        state.follow_agent = false;
        assert_eq!(follow_move(&mut state, &doc), None);
        assert_eq!(state.followed_rev, 14);

        state.follow_agent = true;
        state.activity_turns[0].after_rev = 15;
        let moved = follow_move(&mut state, &doc).expect("a new save is followed");
        assert_eq!(moved.scene_index, 1);
        assert_eq!(moved.time_secs, 2.5);
        assert_eq!(moved.layer_id, "l-title");
        assert_eq!(follow_move(&mut state, &doc), None);
    }
}
