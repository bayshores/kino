//! Storyboard freeze, diff, pagination, and pacing helpers matching `backend/agent/board.mjs`
//! and `backend/agent/board-pace.mjs`.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::Utc;
use kino_schema::{
    Board, BoardCrop, BoardInPoint, BoardShot, BoardText, CueKind, Document, HoldUntil,
};
use kino_store::AgentState;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const BOARD_FPS: f64 = 30.0;
pub const CUT_FRAMES: i64 = 6;
pub const CROP_SHARE: f64 = 5.0;
const BOARDS_KEPT: usize = 20;
const REVISIONS_KEPT: usize = 50;
const ONE_FRAME: f64 = 1.0 / 30.0;

/// Frozen copy of an approved storyboard persisted inside `AgentState.boards`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrozenBoard {
    pub round_id: String,
    pub frozen_at: String,
    pub rev: u64,
    pub copy: Board,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub music_file: Option<String>,
    #[serde(default)]
    pub revisions: Vec<String>,
    #[serde(default)]
    pub lapsed: bool,
    #[serde(default)]
    pub lapse_reasons: Vec<String>,
}

/// Diff comparing an approved storyboard copy against the current document board.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardDiff {
    pub lapse: Vec<String>,
    pub revisions: Vec<String>,
    pub changed_shots: Vec<String>,
    pub gaps: Vec<String>,
}

impl BoardDiff {
    pub fn is_empty(&self) -> bool {
        self.lapse.is_empty() && self.revisions.is_empty() && self.gaps.is_empty()
    }
}

fn frames_diff(a: f64, b: f64) -> i64 {
    ((a - b).abs() * BOARD_FPS).round() as i64
}

fn plural(count: usize, singular: &str) -> String {
    if count == 1 {
        format!("{count} {singular}")
    } else {
        format!("{count} {singular}s")
    }
}

fn format_sec(v: f64) -> String {
    let rounded = (v * 100.0).round() / 100.0;
    if (rounded - rounded.round()).abs() < 1e-6 {
        format!("{}", rounded.round() as i64)
    } else {
        format!("{rounded:.2}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

fn text_without_until(text: &BoardText) -> Value {
    match text {
        BoardText::None(s) => Value::String(s.clone()),
        BoardText::Spec(spec) => {
            let mut copy = spec.clone();
            copy.until = None;
            serde_json::to_value(copy).unwrap_or(Value::Null)
        }
    }
}

fn crop_change(before: [f64; 4], after: [f64; 4], frame_w: f64, frame_h: f64) -> (f64, f64) {
    let [x, y, w, h] = before;
    let [x2, y2, w2, h2] = after;
    let safe_w = w.abs().max(1e-6);
    let safe_h = h.abs().max(1e-6);
    let tall = if frame_w > 0.0 {
        frame_h / frame_w
    } else {
        1.0
    };
    let edges = [
        (x2 - x).abs() / safe_w,
        ((x2 + w2) - (x + w)).abs() / safe_w,
        ((y2 - y).abs() / safe_h) * tall,
        (((y2 + h2) - (y + h)).abs() / safe_h) * tall,
    ];
    let max_edge = edges.into_iter().fold(0.0_f64, f64::max);
    let moved = ((max_edge * 100.0) * 10.0).round() / 10.0;
    let resized = ((((w2 - w).abs() / safe_w) * 100.0) * 10.0).round() / 10.0;
    (moved, resized)
}

fn near_beat(time: f64, beats: &[f64]) -> Option<f64> {
    beats
        .iter()
        .copied()
        .find(|b| (time - *b).abs() <= ONE_FRAME + 1e-9)
}

fn music_file_of(doc: &Document, board: &Board) -> Option<String> {
    if board.music == "none" {
        return None;
    }
    doc.scenes
        .first()
        .and_then(|scene| scene.layers.iter().find(|l| l.id == board.music))
        .map(|l| l.src.clone())
        .filter(|s| !s.is_empty())
}

fn beat_times_of(doc: &Document) -> Vec<f64> {
    doc.cues
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|c| c.kind == CueKind::Beat)
        .map(|c| c.time)
        .collect()
}

/// Detect gaps or overlaps between consecutive shots on a board.
pub fn board_coverage_issues(board: &Board) -> Vec<String> {
    let mut issues = Vec::new();
    let mut sorted: Vec<&BoardShot> = board.shots.iter().collect();
    sorted.sort_by(|a, b| a.cue.total_cmp(&b.cue));
    for pair in sorted.windows(2) {
        let end_prev = pair[0].cue + pair[0].dur;
        let start_next = pair[1].cue;
        let diff = start_next - end_prev;
        if diff > ONE_FRAME {
            issues.push(format!(
                "a gap at {} to {} s",
                format_sec(end_prev),
                format_sec(start_next)
            ));
        } else if diff < -ONE_FRAME {
            issues.push(format!(
                "an overlap at {} to {} s",
                format_sec(start_next),
                format_sec(end_prev)
            ));
        }
    }
    issues
}

struct TimeMove<'a> {
    shot_id: &'a str,
    n: usize,
    what: &'a str,
    before: f64,
    after: f64,
    beat_check: bool,
}

fn record_time_move(
    diff: &mut BoardDiff,
    changed: &mut HashSet<String>,
    beats: &[f64],
    mv: TimeMove<'_>,
) {
    let count = frames_diff(mv.before, mv.after);
    if count == 0 {
        return;
    }
    let line = format!(
        "shot {} {} moved {}",
        mv.n,
        mv.what,
        plural(count as usize, "frame")
    );
    if count > CUT_FRAMES {
        diff.lapse.push(line);
        changed.insert(mv.shot_id.to_string());
        return;
    }
    if mv.beat_check
        && let Some(beat) = near_beat(mv.after, beats)
        && (mv.before - beat).abs() > ONE_FRAME + 1e-9
    {
        diff.revisions.push(format!("revision: {line} onto a beat"));
        return;
    }
    diff.revisions.push(format!("revision: {line}"));
}

/// Compare an approved storyboard snapshot against the current storyboard.
pub fn diff_boards(
    approved: &Board,
    current: &Board,
    frame_w: f64,
    frame_h: f64,
    beats: &[f64],
) -> BoardDiff {
    let mut diff = BoardDiff::default();
    let mut changed = HashSet::new();

    if approved.music != current.music {
        diff.lapse.push("music changed".to_string());
    }

    let place: HashMap<&str, usize> = current
        .shots
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id.as_str(), i + 1))
        .collect();
    let old: HashMap<&str, &BoardShot> =
        approved.shots.iter().map(|s| (s.id.as_str(), s)).collect();
    let old_next: HashMap<&str, Option<&str>> = approved
        .shots
        .iter()
        .enumerate()
        .map(|(i, s)| {
            (
                s.id.as_str(),
                approved.shots.get(i + 1).map(|n| n.id.as_str()),
            )
        })
        .collect();

    let kept_old: Vec<&str> = approved
        .shots
        .iter()
        .map(|s| s.id.as_str())
        .filter(|id| place.contains_key(id))
        .collect();
    let kept_new: Vec<&str> = current
        .shots
        .iter()
        .map(|s| s.id.as_str())
        .filter(|id| old.contains_key(id))
        .collect();
    if kept_old != kept_new {
        diff.lapse.push("shot order changed".to_string());
    }

    for shot in &approved.shots {
        if !place.contains_key(shot.id.as_str()) {
            diff.lapse.push(format!(
                "the shot at {} to {} s removed",
                format_sec(shot.cue),
                format_sec(shot.cue + shot.dur)
            ));
        }
    }

    for (index, shot) in current.shots.iter().enumerate() {
        let n = index + 1;
        let Some(before) = old.get(shot.id.as_str()) else {
            diff.lapse.push(format!("shot {n} added"));
            changed.insert(shot.id.clone());
            continue;
        };

        if before.media != shot.media {
            diff.lapse.push(format!("shot {n} media changed"));
            changed.insert(shot.id.clone());
        }
        if text_without_until(&before.text) != text_without_until(&shot.text) {
            diff.lapse.push(format!("shot {n} text changed"));
            changed.insert(shot.id.clone());
        }
        if before.sound != shot.sound {
            diff.lapse.push(format!("shot {n} sound changed"));
            changed.insert(shot.id.clone());
        }
        if before.pacing != shot.pacing {
            diff.lapse.push(format!("shot {n} pacing changed"));
            changed.insert(shot.id.clone());
        }
        if before.follow != shot.follow {
            diff.lapse.push(format!("shot {n} follow changed"));
            changed.insert(shot.id.clone());
        }
        if before.move_spec != shot.move_spec {
            diff.lapse.push(format!("shot {n} move changed"));
            changed.insert(shot.id.clone());
        }

        record_time_move(
            &mut diff,
            &mut changed,
            beats,
            TimeMove {
                shot_id: &shot.id,
                n,
                what: "cut",
                before: before.cue,
                after: shot.cue,
                beat_check: true,
            },
        );

        let next_id = current.shots.get(index + 1).map(|s| s.id.as_str());
        let end_before = before.cue + before.dur;
        let end_now = shot.cue + shot.dur;
        if next_id.is_none() || old_next.get(shot.id.as_str()).copied().flatten() != next_id {
            record_time_move(
                &mut diff,
                &mut changed,
                beats,
                TimeMove {
                    shot_id: &shot.id,
                    n,
                    what: "end",
                    before: end_before,
                    after: end_now,
                    beat_check: false,
                },
            );
        } else if frames_diff(end_before, end_now) > CUT_FRAMES {
            changed.insert(shot.id.clone());
        }

        if let (BoardInPoint::Seconds(b_in), BoardInPoint::Seconds(c_in)) =
            (&before.in_point, &shot.in_point)
        {
            record_time_move(
                &mut diff,
                &mut changed,
                beats,
                TimeMove {
                    shot_id: &shot.id,
                    n,
                    what: "in-point",
                    before: *b_in,
                    after: *c_in,
                    beat_check: false,
                },
            );
        }

        match (&before.crop, &shot.crop) {
            (BoardCrop::Box(b_box), BoardCrop::Box(c_box)) => {
                let (moved, resized) = crop_change(*b_box, *c_box, frame_w, frame_h);
                let mut parts = Vec::new();
                if moved > 0.0 {
                    parts.push(format!("moved {moved}%"));
                }
                if resized > 0.0 {
                    parts.push(format!("resized {resized}%"));
                }
                if !parts.is_empty() {
                    let line = format!("shot {n} crop {} of the frame width", parts.join(" and "));
                    if moved > CROP_SHARE || resized > CROP_SHARE {
                        diff.lapse.push(line);
                        changed.insert(shot.id.clone());
                    } else {
                        diff.revisions.push(format!("revision: {line}"));
                    }
                }
            }
            (a, b) if a != b => {
                diff.lapse.push(format!("shot {n} crop changed"));
                changed.insert(shot.id.clone());
            }
            _ => {}
        }

        if before.subject != shot.subject {
            diff.revisions
                .push(format!("revision: shot {n} subject changed"));
        }
        if before.why != shot.why {
            diff.revisions
                .push(format!("revision: shot {n} reason changed"));
        }
        if before.alts != shot.alts {
            diff.revisions
                .push(format!("revision: shot {n} options changed"));
        }

        let before_until = match &before.text {
            BoardText::Spec(s) => s.until.as_ref(),
            _ => None,
        };
        let now_until = match &shot.text {
            BoardText::Spec(s) => s.until.as_ref(),
            _ => None,
        };
        if before_until != now_until {
            let desc = match now_until {
                None => "their shot's end".to_string(),
                Some(HoldUntil::Seconds(t)) => format!("{} s", format_sec(*t)),
                Some(HoldUntil::ShotId(id)) => format!("shot {id}'s end"),
            };
            diff.revisions
                .push(format!("revision: shot {n} words held until {desc}"));
        }
    }

    if approved.calls != current.calls {
        diff.revisions
            .push("revision: my calls changed".to_string());
    }
    let added_open: Vec<&String> = current
        .open
        .iter()
        .filter(|item| !approved.open.contains(item))
        .collect();
    if !added_open.is_empty() {
        diff.lapse
            .push(format!("{} added", plural(added_open.len(), "open item")));
    } else if approved.open != current.open {
        diff.revisions
            .push("revision: open items changed".to_string());
    }

    diff.gaps = board_coverage_issues(current);
    diff.lapse.extend(diff.gaps.iter().cloned());
    diff.changed_shots = changed.into_iter().collect();
    diff.changed_shots.sort();
    diff
}

/// Freeze the document's current storyboard as an approved copy on `state.boards`.
pub fn freeze_board(
    state: &mut AgentState,
    doc: &Document,
    round_id: &str,
    rev: u64,
) -> Option<FrozenBoard> {
    let board = doc.board.clone()?;
    let frozen = FrozenBoard {
        round_id: round_id.to_string(),
        frozen_at: Utc::now().to_rfc3339(),
        rev,
        music_file: music_file_of(doc, &board),
        copy: board,
        revisions: Vec::new(),
        lapsed: false,
        lapse_reasons: Vec::new(),
    };
    if let Ok(val) = serde_json::to_value(&frozen) {
        state.boards.push(val);
        if state.boards.len() > BOARDS_KEPT {
            let excess = state.boards.len() - BOARDS_KEPT;
            state.boards.drain(0..excess);
        }
    }
    Some(frozen)
}

/// Compare the latest frozen board against `doc.board` and update its revision/lapse log.
pub fn settle_board(state: &mut AgentState, doc: &Document) -> Option<BoardDiff> {
    let last_val = state.boards.last_mut()?;
    let mut frozen: FrozenBoard = serde_json::from_value(last_val.clone()).ok()?;
    let (frame_w, frame_h) = doc
        .scenes
        .first()
        .map(|s| (s.width, s.height))
        .unwrap_or((1920.0, 1080.0));
    let beats = beat_times_of(doc);

    let mut diff = match &doc.board {
        Some(board) => {
            let mut d = diff_boards(&frozen.copy, board, frame_w, frame_h, &beats);
            let current_music = music_file_of(doc, board);
            if frozen.copy.music != "none"
                && frozen.copy.music == board.music
                && frozen.music_file != current_music
            {
                let msg = if current_music.is_some() {
                    "music file changed"
                } else {
                    "music removed"
                };
                d.lapse.insert(0, msg.to_string());
            }
            d
        }
        None => BoardDiff {
            lapse: vec!["board removed".to_string()],
            ..BoardDiff::default()
        },
    };

    frozen.lapsed = !diff.lapse.is_empty();
    frozen.lapse_reasons = diff.lapse.clone();
    for rev_line in &diff.revisions {
        if !frozen.revisions.contains(rev_line) {
            frozen.revisions.push(rev_line.clone());
        }
    }
    if frozen.revisions.len() > REVISIONS_KEPT {
        let excess = frozen.revisions.len() - REVISIONS_KEPT;
        frozen.revisions.drain(0..excess);
    }

    if let Ok(updated) = serde_json::to_value(&frozen) {
        *last_val = updated;
    }

    if diff.is_empty() {
        diff.revisions.clear();
    }
    Some(diff)
}

/// Paginate storyboard shots cleanly for compact agent responses.
pub fn board_pages(board: &Board, page: usize, per_page: usize) -> Value {
    let per_page = per_page.clamp(1, 30);
    let total_shots = board.shots.len();
    let total_pages = total_shots.div_ceil(per_page).max(1);
    let page = page.clamp(1, total_pages);
    let start = (page - 1) * per_page;
    let end = (start + per_page).min(total_shots);
    let slice: Vec<Value> = board.shots[start..end]
        .iter()
        .enumerate()
        .map(|(offset, shot)| {
            let mut row = BTreeMap::new();
            row.insert("index".to_string(), json!(start + offset + 1));
            row.insert("id".to_string(), json!(shot.id));
            row.insert("cue".to_string(), json!(shot.cue));
            row.insert("dur".to_string(), json!(shot.dur));
            row.insert("media".to_string(), json!(shot.media));
            row.insert("pacing".to_string(), json!(shot.pacing));
            row.insert("why".to_string(), json!(shot.why));
            Value::Object(row.into_iter().collect())
        })
        .collect();

    json!({
        "rev": board.rev,
        "music": board.music,
        "page": page,
        "totalPages": total_pages,
        "totalShots": total_shots,
        "shots": slice,
        "open": board.open,
    })
}

/// Compute pacing metrics for a document's storyboard (cuts/sec, beat alignment, duration stats).
pub fn board_pace_summary(doc: &Document) -> Value {
    let Some(board) = &doc.board else {
        return json!({ "hasBoard": false });
    };
    let beats = beat_times_of(doc);
    let count = board.shots.len();
    let total_dur: f64 = board.shots.iter().map(|s| s.dur).sum();
    let avg = if count > 0 {
        total_dur / count as f64
    } else {
        0.0
    };
    let min = board
        .shots
        .iter()
        .map(|s| s.dur)
        .fold(f64::INFINITY, f64::min);
    let max = board.shots.iter().map(|s| s.dur).fold(0.0_f64, f64::max);
    let on_beat = board
        .shots
        .iter()
        .filter(|s| near_beat(s.cue, &beats).is_some())
        .count();
    let cuts_per_sec = if total_dur > 0.0 {
        count as f64 / total_dur
    } else {
        0.0
    };
    let issues = board_coverage_issues(board);

    json!({
        "hasBoard": true,
        "rev": board.rev,
        "shots": count,
        "totalSeconds": (total_dur * 100.0).round() / 100.0,
        "avgShotSeconds": (avg * 100.0).round() / 100.0,
        "minShotSeconds": if min.is_finite() { (min * 100.0).round() / 100.0 } else { 0.0 },
        "maxShotSeconds": (max * 100.0).round() / 100.0,
        "cutsPerSecond": (cuts_per_sec * 100.0).round() / 100.0,
        "beatsDetected": beats.len(),
        "cutsOnBeat": on_beat,
        "coverageIssues": issues,
    })
}
