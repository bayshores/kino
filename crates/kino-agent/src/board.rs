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

/// One approval of the storyboard kept in `AgentState.boards`, in the original's shape
/// (board.mjs freezeBoard): the board round it passed (`stop`), the board's own rev, the project
/// rev the round showed, who passed it ("chat", "settings" or "dashboard"), the reply's reading,
/// the file its music layer played, a copy of the board, and what happened since.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrozenBoard {
    pub stop: String,
    #[serde(default)]
    pub board: Option<u64>,
    #[serde(default)]
    pub rev: Option<u64>,
    pub at: String,
    pub by: String,
    #[serde(default, rename = "read_as")]
    pub read_as: Option<String>,
    #[serde(default)]
    pub music_file: Option<String>,
    pub copy: Board,
    /// Set while the approval no longer stands; `gap` when only a gap or overlap lapsed it.
    #[serde(default)]
    pub lapsed: Option<Lapse>,
    #[serde(default)]
    pub revisions: Vec<RevisionLine>,
}

/// Why and since when an approval lapsed (board.mjs settleBoard).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lapse {
    pub at: String,
    #[serde(default)]
    pub rev: Option<u64>,
    pub why: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gap: bool,
}

/// A small change logged against an approval that still stands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RevisionLine {
    pub at: String,
    #[serde(default)]
    pub rev: Option<u64>,
    pub line: String,
}

// The readings that pass a stop, and the stops after the storyboard whose answer supersedes its
// lapse; after one, only these still lapse the board (the person would not recognize the video).
const PASSING_READS: [&str; 2] = ["approve", "approve with notes"];
const LATER_KINDS: [&str; 3] = ["rough", "color", "sound"];
static MAJOR: std::sync::LazyLock<regex_lite::Regex> = std::sync::LazyLock::new(|| {
    regex_lite::Regex::new(r"music|shot order changed|removed|added|media changed|sound changed")
        .unwrap()
});
static HANDED_OVER: std::sync::LazyLock<regex_lite::Regex> = std::sync::LazyLock::new(|| {
    regex_lite::Regex::new(
        r"(?i)^\s*(?:it'?s\s+)?(?:your call|up to you|you decide|you pick|whatever you think)[\s.!]*$",
    )
    .unwrap()
});
// A lapsed approval whose board is back as approved still needs asking again (a lapse sticks).
pub(crate) const BACK: &str = "changed, then changed back to what you approved";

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

pub(crate) fn frames_diff(a: f64, b: f64) -> i64 {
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

pub(crate) fn crop_change(
    before: [f64; 4],
    after: [f64; 4],
    frame_w: f64,
    frame_h: f64,
) -> (f64, f64) {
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

pub(crate) fn music_file_of(doc: &Document, board: &Board) -> Option<String> {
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

// How a round was read: the original's answer object, or this app's flat readAs.
fn read_of(round: &Value) -> Option<&str> {
    round["answer"]["read_as"]
        .as_str()
        .or_else(|| round["readAs"].as_str())
}

/// True when a board round passed: allowed by the person's settings, or answered approve or
/// approve with notes (this app stores those as approved and approved_with_notes).
fn round_passed(round: &Value) -> bool {
    match round["status"].as_str().unwrap_or("") {
        "allowed" | "approved" | "approved_with_notes" => true,
        "answered" => read_of(round).is_some_and(|read| PASSING_READS.contains(&read)),
        _ => false,
    }
}

/// The index in `state.boards` of the approval the board stands on: the frozen entry of the
/// latest board round when that round passed, else None (board.mjs activeApproval). A redo, a
/// round still waiting or one that lapsed has none. The entry may itself have lapsed.
pub fn active_approval(state: &AgentState) -> Option<usize> {
    let round = state
        .stops
        .iter()
        .rev()
        .find(|round| round["kind"] == "board")?;
    if !round_passed(round) {
        return None;
    }
    let id = round["id"].as_str()?;
    state.boards.iter().rposition(|entry| entry["stop"] == id)
}

/// How an open board stop stands for the final-render refusal (stops-steps.mjs roundPassed and
/// openWords): None when its latest round passed and the board it froze still stands, else
/// "board" (never asked) or "board (C1 waiting)", "(C1 redo)", "(C1 lapsed)" or "(C1 changed
/// since approved)" when the board changed past kino's tolerances after the approval.
pub fn board_open_words(state: &AgentState) -> Option<String> {
    let Some(round) = state
        .stops
        .iter()
        .rev()
        .find(|round| round["kind"] == "board")
    else {
        return Some("board".to_string());
    };
    let id = round["id"].as_str().unwrap_or("");
    let standing = state
        .boards
        .iter()
        .rev()
        .find(|entry| entry["stop"] == id)
        .is_some_and(|entry| entry["lapsed"].is_null());
    if standing && round_passed(round) {
        return None;
    }
    let words = match round["status"].as_str().unwrap_or("") {
        "rejected" => "redo",
        "answered" if read_of(round) == Some("redo") => "redo",
        "waiting" => "waiting",
        "lapsed" => "lapsed",
        "reopened" => "reopened",
        "allowed" => "asking again",
        _ => "changed since approved",
    };
    Some(format!("board ({id} {words})"))
}

/// A board round passed: keeps a copy of the board it showed and the file its music layer played
/// (board.mjs freezeBoard; the last 20). An approval adds an entry and never changes one.
/// `by`: "chat" (the agent recorded the person's reply), "settings" or "dashboard".
pub fn freeze_board(
    state: &mut AgentState,
    doc: &Document,
    round_id: &str,
    by: &str,
) -> Option<FrozenBoard> {
    let board = doc.board.clone()?;
    let round = state.stops.iter().find(|round| round["id"] == round_id);
    let frozen = FrozenBoard {
        stop: round_id.to_string(),
        board: Some(board.rev),
        rev: round.and_then(|round| round["rev"].as_u64()),
        at: now_iso(),
        by: by.to_string(),
        read_as: round.and_then(read_of).map(String::from),
        music_file: music_file_of(doc, &board),
        copy: board,
        lapsed: None,
        revisions: Vec::new(),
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

/// Records what a board answer means for the board (stops-board.mjs recordBoardAnswer): approve
/// and approve with notes freeze the board shown; redo and approve with notes keep it as the
/// board answered (`boardAnswered`), so the next round can name what changed since.
pub fn record_board_answer(
    state: &mut AgentState,
    doc: &Document,
    round_id: &str,
    read_as: &str,
    by: &str,
) {
    if PASSING_READS.contains(&read_as)
        && freeze_board(state, doc, round_id, by).is_some()
        && let Some(entry) = state.boards.last_mut()
        && entry["read_as"].is_null()
    {
        // A dashboard answer keeps no read on the round: the reply's own.
        entry["read_as"] = json!(read_as);
    }
    if matches!(read_as, "redo" | "approve with notes")
        && let Some(board) = &doc.board
    {
        state.extra.insert(
            "boardAnswered".to_string(),
            json!({ "stop": round_id, "rev": board.rev, "copy": board, "musicFile": music_file_of(doc, board) }),
        );
    }
}

// ---- what the person named (board.mjs namedShots, stops-board.mjs namedWords) ----------------

fn regex(pattern: &str) -> regex_lite::Regex {
    regex_lite::Regex::new(pattern).expect("named shots pattern")
}

// The word "shot" or "shots" before a number ("shot 3", "shots #2"); the number is checked after.
static SHOT_WORD: std::sync::LazyLock<regex_lite::Regex> =
    std::sync::LazyLock::new(|| regex(r"(?i)\b(shots?)\s*#?\s*"));
// After "shots": a range ("2-4", "2 to 4") and a list (commas, "and", "&"). After "shot": only a
// dash range and "and" or "&", so "shot 5 to 1 second" and "shot 4, 2 things" name one shot.
static RANGE_ONE: std::sync::LazyLock<regex_lite::Regex> =
    std::sync::LazyLock::new(|| regex(r"^\s*[-\x{2013}\x{2014}]\s*"));
static RANGE_MANY: std::sync::LazyLock<regex_lite::Regex> =
    std::sync::LazyLock::new(|| regex(r"^\s*(?:[-\x{2013}\x{2014}]|to\b)\s*"));
static JOIN_ONE: std::sync::LazyLock<regex_lite::Regex> =
    std::sync::LazyLock::new(|| regex(r"^\s*(?:and\s+|&\s*)"));
static JOIN_MANY: std::sync::LazyLock<regex_lite::Regex> =
    std::sync::LazyLock::new(|| regex(r"^\s*(?:,\s*(?:and\s+)?|and\s+|&\s*)"));
// What makes a number a length or a count, not a shot: "1.5", "2 s", "3 frames", "20%".
static MEASURE: std::sync::LazyLock<regex_lite::Regex> = std::sync::LazyLock::new(|| {
    regex(
        r"(?i)^(?:\.\d|\s*(?:%|(?:s|secs?|seconds?|ms|f|frames?|fps|x|times|mins?|minutes?|beats?|px|pixels?|percent|things?|others?)\b))",
    )
});
static ENDS: std::sync::LazyLock<regex_lite::Regex> =
    std::sync::LazyLock::new(|| regex(r"(?i)\b(first|last)\s+shot\b"));
static TOKEN: std::sync::LazyLock<regex_lite::Regex> =
    std::sync::LazyLock::new(|| regex(r"[A-Za-z0-9_-]+"));

/// Whether the 16 characters after a number make it a length or a count.
fn is_measure(rest: &str) -> bool {
    let head: String = rest.chars().take(16).collect();
    MEASURE.is_match(&head)
}

/// The number at `from` when it is a place: (value, end).
fn place_at(text: &str, from: usize) -> Option<(usize, usize)> {
    let digits = text[from..].bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let end = from + digits;
    if is_measure(&text[end..]) {
        return None;
    }
    text[from..end].parse().ok().map(|value| (value, end))
}

/// The [from, to] places a list names, read from `at` (`many`: after "shots").
fn places_from(text: &str, at: usize, many: bool) -> Vec<(usize, usize)> {
    let (range, join) = if many {
        (&*RANGE_MANY, &*JOIN_MANY)
    } else {
        (&*RANGE_ONE, &*JOIN_ONE)
    };
    let take = |pattern: &regex_lite::Regex, from: usize| {
        pattern.find(&text[from..]).map(|found| from + found.end())
    };
    let mut spans = Vec::new();
    let mut first = place_at(text, at);
    while let Some((from, mut end)) = first {
        let mut to = from;
        if let Some((last, last_end)) = take(range, end).and_then(|dash| place_at(text, dash)) {
            (to, end) = (last, last_end);
        }
        spans.push((from, to));
        first = take(join, end).and_then(|joined| place_at(text, joined));
    }
    spans
}

/// Whether an id is read as a word: it has a letter and a digit, and it is not a length or a
/// count ("2s", "30fps").
fn word_id(id: &str) -> bool {
    if !id.bytes().any(|b| b.is_ascii_digit()) || !id.bytes().any(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    let digits = id.bytes().take_while(u8::is_ascii_digit).count();
    !(digits > 0 && is_measure(&id[digits..]))
}

/// The shots the person's words name (board.mjs namedShots): the ids, in board order, no
/// repeats. `ids` are the shot ids in the order the round showed them; numbers are 1-based places
/// in that list. Reads "shot 3", "shots 3, 5 and 7", "shots 2-4" (or "2 to 4"), an id such as
/// "S3", "first shot" and "last shot"; a number that is a length or a count is not a shot.
pub fn named_shots(words: &str, ids: &[String]) -> Vec<String> {
    let mut places = HashSet::new();
    for found in SHOT_WORD.captures_iter(words) {
        let (Some(whole), Some(word)) = (found.get(0), found.get(1)) else {
            continue;
        };
        if !words[whole.end()..].starts_with(|c: char| c.is_ascii_digit()) {
            continue;
        }
        let many = word.as_str().eq_ignore_ascii_case("shots");
        for (a, b) in places_from(words, whole.end(), many) {
            let (low, high) = (a.min(b), a.max(b));
            places.extend(low..=high.min(ids.len()));
        }
    }
    for found in ENDS.captures_iter(words) {
        if !ids.is_empty() {
            let first = found[1].eq_ignore_ascii_case("first");
            places.insert(if first { 1 } else { ids.len() });
        }
    }
    let tokens: HashSet<String> = TOKEN
        .find_iter(words)
        .map(|token| token.as_str().to_lowercase())
        .collect();
    ids.iter()
        .enumerate()
        .filter(|(index, id)| {
            places.contains(&(index + 1)) || (word_id(id) && tokens.contains(&id.to_lowercase()))
        })
        .map(|(_, id)| id.clone())
        .collect()
}

/// The named shots as the agent reads them (stops-board.mjs namedWords): "shot 3", "shots 2 and
/// 5", "shots 1, 2, 3, and 2 more".
pub fn named_words(named: &[String], shown: &[String]) -> String {
    let places: Vec<String> = named
        .iter()
        .filter_map(|id| shown.iter().position(|s| s == id))
        .map(|index| (index + 1).to_string())
        .collect();
    let listed = &places[..places.len().min(3)];
    if places.len() > 3 {
        return format!("shots {}, and {} more", listed.join(", "), places.len() - 3);
    }
    match listed {
        [one] => format!("shot {one}"),
        [rest @ .., last] => format!("shots {} and {last}", rest.join(", ")),
        [] => "shots ".to_string(),
    }
}

/// The shot ids a board round showed (stops-board.mjs shownIds): the round's own list, else the
/// board's shots.
pub fn shown_ids(round: &Value, doc: Option<&Document>) -> Vec<String> {
    if let Some(shown) = round["shown"].as_array() {
        return shown
            .iter()
            .filter_map(Value::as_str)
            .map(ToString::to_string)
            .collect();
    }
    doc.and_then(|doc| doc.board.as_ref())
        .map(|board| board.shots.iter().map(|shot| shot.id.clone()).collect())
        .unwrap_or_default()
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

// What the board, its coverage and its music file are: a change to any is a board change
// (board.mjs boardPrint).
fn board_print(doc: &Document) -> Value {
    json!([
        doc.board,
        doc.board.as_ref().map(board_coverage_issues),
        doc.board
            .as_ref()
            .and_then(|board| music_file_of(doc, board)),
    ])
}

/// The rough, color or sound round answered after the approval's board round (board.mjs
/// laterAnswer): (id, kind), or None. Rounds allowed without an answer do not count.
fn later_answer(state: &AgentState, stop: &str) -> Option<(String, String)> {
    let from = state.stops.iter().position(|round| round["id"] == stop)?;
    state.stops[from + 1..]
        .iter()
        .find(|round| {
            LATER_KINDS.contains(&round["kind"].as_str().unwrap_or(""))
                && !matches!(round.get("answer"), None | Some(Value::Null))
        })
        .map(|round| {
            (
                round["id"].as_str().unwrap_or("").to_string(),
                round["kind"].as_str().unwrap_or("").to_string(),
            )
        })
}

// The person handed the board over in chat ("your call"): their words, or None.
fn handed_over(round: Option<&Value>) -> Option<String> {
    let round = round?;
    let via = round["answer"]["via"]
        .as_str()
        .or_else(|| round["via"].as_str());
    let words = round["answer"]["words"]
        .as_str()
        .or_else(|| round["answer"].as_str())?;
    (via == Some("chat") && HANDED_OVER.is_match(words)).then(|| words.trim().to_string())
}

// The board's changes now against the approval's copy, with the music file and its gaps.
pub(crate) fn lapse_now(frozen: &FrozenBoard, doc: &Document) -> BoardDiff {
    let Some(board) = &doc.board else {
        return BoardDiff {
            lapse: vec!["board removed".to_string()],
            ..BoardDiff::default()
        };
    };
    let (frame_w, frame_h) = doc
        .scenes
        .first()
        .map(|s| (s.width, s.height))
        .unwrap_or((1920.0, 1080.0));
    let mut diff = diff_boards(&frozen.copy, board, frame_w, frame_h, &beat_times_of(doc));
    let music_now = music_file_of(doc, board);
    if frozen.copy.music != "none"
        && frozen.copy.music == board.music
        && frozen.music_file != music_now
    {
        let line = if music_now.is_some() {
            "music file changed"
        } else {
            "music removed"
        };
        diff.lapse.insert(0, line.to_string());
    }
    diff
}

// Logs the lines not logged yet; returns those.
fn log_revisions(frozen: &mut FrozenBoard, lines: Vec<String>, at: &str, rev: u64) -> Vec<String> {
    let added: Vec<String> = lines
        .into_iter()
        .filter(|line| !frozen.revisions.iter().any(|entry| &entry.line == line))
        .collect();
    frozen
        .revisions
        .extend(added.iter().map(|line| RevisionLine {
            at: at.to_string(),
            rev: Some(rev),
            line: line.clone(),
        }));
    if frozen.revisions.len() > REVISIONS_KEPT {
        let excess = frozen.revisions.len() - REVISIONS_KEPT;
        frozen.revisions.drain(0..excess);
    }
    added
}

/// What settling the board against its approval found (board.mjs settleBoard).
struct Settled {
    lapsed: Option<Vec<String>>,
    earlier: bool,
    revisions: Vec<String>,
    stands: bool,
}

fn settle_entry(state: &AgentState, frozen: &mut FrozenBoard, doc: &Document, rev: u64) -> Settled {
    let at = now_iso();
    let mut changes = lapse_now(frozen, doc);
    let round = state
        .stops
        .iter()
        .find(|round| round["id"] == frozen.stop.as_str());
    let done = |frozen: &mut FrozenBoard, lines: Vec<String>, stands: bool| Settled {
        lapsed: None,
        earlier: false,
        revisions: log_revisions(frozen, lines, &at, rev),
        stands,
    };
    if let Some(words) = handed_over(round) {
        frozen.lapsed = None;
        let mut lines = changes.revisions.clone();
        lines.extend(
            changes
                .lapse
                .iter()
                .filter(|line| !changes.gaps.contains(line))
                .map(|line| format!("after \"{words}\": {line}")),
        );
        return done(frozen, lines, false);
    }
    if let Some((id, kind)) = later_answer(state, &frozen.stop) {
        // Past the board: fixes are logged with the later stop; another song, other footage or
        // shots added, removed or reordered still lapse it.
        let (major, minor): (Vec<String>, Vec<String>) = changes
            .lapse
            .iter()
            .cloned()
            .partition(|line| MAJOR.is_match(line));
        let minor: Vec<String> = minor
            .into_iter()
            .map(|line| format!("after {id} {kind}: {line}"))
            .collect();
        if major.is_empty() {
            frozen.lapsed = None;
            let mut lines = changes.revisions.clone();
            lines.extend(minor);
            return done(frozen, lines, false);
        }
        changes.revisions.extend(minor);
        changes.lapse = major;
        changes.gaps.clear();
    }
    let earlier = frozen.lapsed.is_some();
    if let Some(lapse) = frozen.lapsed.as_mut().filter(|lapse| !lapse.gap) {
        lapse.why = if changes.lapse.is_empty() {
            vec![BACK.to_string()]
        } else {
            changes.lapse
        };
        return Settled {
            lapsed: Some(lapse.why.clone()),
            earlier,
            revisions: Vec::new(),
            stands: false,
        };
    }
    if !changes.lapse.is_empty() {
        let gap = changes.lapse.len() == changes.gaps.len();
        let (since, since_rev) = frozen
            .lapsed
            .as_ref()
            .map_or((at.clone(), Some(rev)), |lapse| {
                (lapse.at.clone(), lapse.rev)
            });
        frozen.lapsed = Some(Lapse {
            at: since,
            rev: since_rev,
            why: changes.lapse.clone(),
            gap,
        });
        return Settled {
            lapsed: Some(changes.lapse),
            earlier,
            revisions: Vec::new(),
            stands: false,
        };
    }
    frozen.lapsed = None;
    done(frozen, changes.revisions, earlier)
}

/// After a save that changed the board, its coverage or its music file (an edit, undo or
/// restore from `before` to `doc`): compares the board with the active approval's copy, saves
/// what that means and returns the answer's `board` field (service-stops.mjs settleBoardAfter
/// and boardAnswer): `{rev, approval, lapsed, next}` when the approval lapsed, `{rev, approval,
/// revisions, next}` when a gap's lapse just ended, else `{rev, approval, revisions}`. None
/// when the board did not change or no approval stands. A lapse past the tolerances sticks: an
/// undo back to the copy does not restore it, and asking again makes a new entry.
pub fn settle_board(
    state: &mut AgentState,
    before: &Document,
    doc: &Document,
    project_rev: u64,
) -> Option<Value> {
    if board_print(before) == board_print(doc) {
        return None;
    }
    let index = active_approval(state)?;
    let mut frozen: FrozenBoard = serde_json::from_value(state.boards[index].clone()).ok()?;
    let settled = settle_entry(state, &mut frozen, doc, project_rev);
    if let Ok(updated) = serde_json::to_value(&frozen) {
        state.boards[index] = updated;
    }
    let approval = frozen.stop.clone();
    let rev = doc.board.as_ref().map(|board| board.rev);
    let few = |lines: &[String]| -> Vec<String> {
        if lines.len() > 8 {
            let mut kept = lines[..8].to_vec();
            kept.push(format!("\u{2026} and {} more", lines.len() - 8));
            kept
        } else {
            lines.to_vec()
        }
    };
    if let Some(lapsed) = &settled.lapsed {
        let how = if settled.earlier {
            "that approval has lapsed"
        } else {
            "this change lapses that approval"
        };
        return Some(json!({
            "rev": rev, "approval": approval, "lapsed": few(lapsed),
            "next": format!("{approval} approved the board as it was; {how}: ask again (notes checkpoint {{id:\"board\"}}); kino lists only the changed shots."),
        }));
    }
    if settled.stands {
        let covers = if frozen.copy.music == "none" {
            "video"
        } else {
            "music"
        };
        return Some(json!({
            "rev": rev, "approval": approval, "revisions": few(&settled.revisions),
            "next": format!("the board covers the {covers} again within kino's tolerances: {approval} stands; no need to ask again."),
        }));
    }
    Some(json!({ "rev": rev, "approval": approval, "revisions": few(&settled.revisions) }))
}

/// JavaScript's `Number(value.toFixed(1))`: the nearest tenth of the exact value, the larger one
/// on an exact tie (x.25, x.75), where Rust's own formatting picks the even one.
pub(crate) fn to_fixed1(value: f64) -> f64 {
    if value < 0.0 {
        return -to_fixed1(-value);
    }
    let quarters = value * 4.0;
    if quarters.fract() == 0.0 && (quarters as i64).rem_euclid(2) == 1 {
        return (value * 10.0).ceil() / 10.0;
    }
    format!("{value:.1}").parse().unwrap_or(value)
}

/// The widest window of `frame`'s shape on a file of `source` pixels, centered on `crop`'s center
/// and kept inside the file: [x, y, w, h] in % of the file, one decimal (engine/board.js
/// reframeCrop). kino uses it when it gives a scene with a board another shape.
pub fn reframe_crop(crop: [f64; 4], source: (f64, f64), frame: (f64, f64)) -> [f64; 4] {
    let aspect = frame.0 / frame.1;
    let wide = source.0 / source.1 >= aspect;
    let w = to_fixed1(if wide {
        (aspect * source.1 * 100.0) / source.0
    } else {
        100.0
    });
    let h = to_fixed1(if wide {
        100.0
    } else {
        (source.0 * 100.0) / aspect / source.1
    });
    let [x, y, cw, ch] = crop;
    let place = |center: f64, size: f64| {
        to_fixed1(100.0 - size).min(to_fixed1(center - size / 2.0).max(0.0))
    };
    [place(x + cw / 2.0, w), place(y + ch / 2.0, h), w, h]
}

/// The board with each crop given in [x, y, w, h] (shots and their options) re-framed to `frame`
/// (reframe_crop), or None when no crop changed (engine/board.js reframeBoard). `size_of(src)` is
/// the file's (width, height) or None (a crop on a file of unknown size is kept). Returns the
/// board and the numbers of the shots whose crop changed.
pub fn reframe_board(
    board: &Board,
    frame: (f64, f64),
    size_of: impl Fn(&str) -> Option<(f64, f64)>,
) -> Option<(Board, Vec<usize>)> {
    if board.shots.is_empty() || !(frame.0 > 0.0 && frame.1 > 0.0) {
        return None;
    }
    let mut changed: Vec<usize> = Vec::new();
    let mut redo = |crop: &mut BoardCrop, media: &str, n: usize| {
        let BoardCrop::Box(old) = crop else {
            return;
        };
        if media == "none" {
            return;
        }
        let Some(source) = size_of(media).filter(|(w, h)| *w > 0.0 && *h > 0.0) else {
            return;
        };
        let next = reframe_crop(*old, source, frame);
        if next != *old && !changed.contains(&n) {
            changed.push(n);
        }
        *old = next;
    };
    let mut out = board.clone();
    for (index, shot) in out.shots.iter_mut().enumerate() {
        redo(&mut shot.crop, &shot.media, index + 1);
        for alt in &mut shot.alts {
            let media = alt.media.clone().unwrap_or_else(|| shot.media.clone());
            if let Some(crop) = alt.crop.as_mut() {
                redo(crop, &media, index + 1);
            }
        }
    }
    (!changed.is_empty()).then_some((out, changed))
}

/// kino gave the scene another shape after the board was approved and re-framed the board's
/// crops: the approved copy takes the same new crops, so the approval stands and the change is
/// logged as one revision line (board.mjs reframeApproved). Returns the line logged, or "" with
/// no approval or nothing to re-frame.
pub fn reframe_approved(
    state: &mut AgentState,
    frame: (f64, f64),
    size_of: impl Fn(&str) -> Option<(f64, f64)>,
    label: &str,
    rev: u64,
) -> String {
    let Some(index) = active_approval(state) else {
        return String::new();
    };
    let Ok(mut frozen) = serde_json::from_value::<FrozenBoard>(state.boards[index].clone()) else {
        return String::new();
    };
    let Some((board, shots)) = reframe_board(&frozen.copy, frame, size_of) else {
        return String::new();
    };
    frozen.copy = board;
    let numbers: Vec<String> = shots.iter().map(usize::to_string).collect();
    let word = if shots.len() == 1 { "shot" } else { "shots" };
    let line = format!(
        "revision: {} {word} ({}) re-framed to {label}: kino gave the scene that shape; each crop is the widest window around its old center",
        shots.len(),
        numbers.join(", ")
    );
    log_revisions(&mut frozen, vec![line.clone()], &now_iso(), rev);
    if let Ok(updated) = serde_json::to_value(&frozen) {
        state.boards[index] = updated;
    }
    line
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
