//! The viewing log: while the video plays, what the person does is kept as a few entries that
//! the agent reads (`notes {action:"reactions"}`, kept by `kino_agent::reactions`).
//!
//! Data flow: the shell tells the log when playing starts (`play`), each frame's time (`tick`)
//! and when it stops (`stop`); a seek while playing is a stop where it was and a play where it
//! lands. The log turns that into entries: the ranges played, a jump back over a part
//! ("again"), a jump forward ("skip"), a pause of 1 s or more, and a play-through each time the
//! scene's loop wraps after most of it played. `take_due` hands the batch to one quiet notes call
//! when playing stops or the window goes to the back, at most one call each `SEND_GAP`.
//!
//! A chain of jumps whose landings played less than `CHAIN_WATCH` seconds is one jump, from the
//! first start to the last landing. The scene's own loop wrapping around is never a look-again.
//! Good and bad marks are sent on their own (`UiCommand::MarkReaction`), not here.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// A landing played less than this long (seconds) is part of the next jump's chain.
const CHAIN_WATCH: f64 = 1.0;
/// A stop and a start this close in scene time are the same place (no jump).
const SAME_PLACE: f64 = 0.15;
/// A pause at least this long (seconds) is kept.
const MIN_PAUSE: f64 = 1.0;
/// A loop wrap counts as a play-through when this share of the scene played since the last one.
const THROUGH_SHARE: f64 = 0.9;
/// At most this many entries wait to be sent (the oldest played ranges go first).
const MAX_WAITING: usize = 120;
/// At most one viewing-log call this often; a later one waits its turn.
pub const SEND_GAP: Duration = Duration::from_secs(2);

fn round(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// Total length of a list of `(a, b)` ranges, overlaps counted once.
fn covered_length(ranges: &[(f64, f64)]) -> f64 {
    let mut sorted: Vec<(f64, f64)> = ranges.iter().copied().filter(|(a, b)| b > a).collect();
    sorted.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut total = 0.0;
    let mut end = f64::NEG_INFINITY;
    for (a, b) in sorted {
        if b <= end {
            continue;
        }
        total += b - a.max(end);
        end = b;
    }
    total
}

/// One stretch of playing in one scene.
#[derive(Clone, Debug)]
struct Run {
    scene: String,
    duration: f64,
    from: f64,
    last: f64,
    /// Seconds played by this run before its latest loop wrap.
    watched: f64,
}

/// Where playing last stopped, and how long the run before it played.
#[derive(Clone, Debug)]
struct Stopped {
    scene: String,
    time: f64,
    at: Instant,
    watched: f64,
}

/// A jump not yet kept, while its landing may still be part of a chain.
#[derive(Clone, Debug)]
struct Jump {
    scene: String,
    from: f64,
    to: f64,
}

/// What batch to send now, after `ViewingLog::take_due`.
#[derive(Clone, Debug, PartialEq)]
pub enum Due {
    /// Nothing waits.
    Nothing,
    /// Send these entries to this project now.
    Send {
        project_id: String,
        entries: Vec<Value>,
    },
    /// Entries wait; ask again after this long.
    Later(Duration),
}

/// The viewing log of the open project (in memory only, at most `MAX_WAITING` entries).
#[derive(Debug, Default)]
pub struct ViewingLog {
    project_id: String,
    rev: u64,
    waiting: Vec<Value>,
    run: Option<Run>,
    /// The ranges played since the last play-through, by scene.
    pass: HashMap<String, Vec<(f64, f64)>>,
    stopped: Option<Stopped>,
    jump: Option<Jump>,
    last_sent: Option<Instant>,
    /// A send waits its turn: ask `take_due` again after this long.
    pub retry_after: Option<Duration>,
}

impl ViewingLog {
    /// Playing runs now.
    pub fn running(&self) -> bool {
        self.run.is_some()
    }

    fn push(&mut self, mut entry: Value) {
        entry["rev"] = json!(self.rev);
        self.waiting.push(entry);
        if self.waiting.len() > MAX_WAITING {
            let index = self
                .waiting
                .iter()
                .position(|e| e["kind"] == "played")
                .unwrap_or(0);
            self.waiting.remove(index);
        }
    }

    fn keep_jump(&mut self) {
        let Some(Jump { scene, from, to }) = self.jump.take() else {
            return;
        };
        if (to - from).abs() < SAME_PLACE {
            return;
        }
        let (kind, a, b) = if to < from {
            ("again", to, from)
        } else {
            ("skip", from, to)
        };
        self.push(json!({ "kind": kind, "scene": scene, "a": round(a), "b": round(b) }));
    }

    fn played(&mut self, scene: &str, a: f64, b: f64) {
        if b - a < 0.05 {
            return;
        }
        self.push(json!({ "kind": "played", "scene": scene, "a": round(a), "b": round(b) }));
        self.pass.entry(scene.to_string()).or_default().push((a, b));
    }

    /// Closes the run at `time` and returns how long it played.
    fn close_run(&mut self, time: f64) -> f64 {
        let Some(run) = self.run.take() else {
            return 0.0;
        };
        let end = run.from.max(time.min(run.duration));
        self.played(&run.scene, run.from, end);
        run.watched + (end - run.from)
    }

    /// Playing starts in `scene` of `project_id` (its length `duration` seconds) at `time`.
    /// What still waits for another project comes back, to be sent to it now.
    pub fn play(
        &mut self,
        project_id: &str,
        scene: &str,
        time: f64,
        duration: f64,
        rev: u64,
        now: Instant,
    ) -> Option<Due> {
        let earlier = if self.project_id != project_id {
            let due = self.take_now(true);
            *self = Self {
                project_id: project_id.to_string(),
                ..Self::default()
            };
            matches!(due, Due::Send { .. }).then_some(due)
        } else {
            None
        };
        self.rev = rev;
        match self.stopped.take() {
            Some(stopped) if stopped.scene == scene => {
                if (time - stopped.time).abs() < SAME_PLACE {
                    self.keep_jump();
                    let paused = now.duration_since(stopped.at).as_secs_f64();
                    if paused >= MIN_PAUSE {
                        self.push(json!({
                            "kind": "pause", "scene": scene,
                            "t": round(stopped.time), "s": round(paused),
                        }));
                    }
                } else if let Some(jump) = self
                    .jump
                    .as_mut()
                    .filter(|j| j.scene == scene && stopped.watched < CHAIN_WATCH)
                {
                    jump.to = time;
                } else {
                    self.keep_jump();
                    self.jump = Some(Jump {
                        scene: scene.to_string(),
                        from: stopped.time,
                        to: time,
                    });
                }
            }
            _ => self.keep_jump(),
        }
        self.run = Some(Run {
            scene: scene.to_string(),
            duration: duration.max(1e-3),
            from: time,
            last: time,
            watched: 0.0,
        });
        earlier
    }

    /// The time on screen while playing; a wrap at the scene's end may count a play-through.
    pub fn tick(&mut self, scene: &str, time: f64, duration: f64) {
        let Some(run) = self.run.clone() else {
            return;
        };
        if scene != run.scene {
            // Another scene while playing: its run starts there, without a jump.
            self.close_run(run.last);
            self.keep_jump();
            self.run = Some(Run {
                scene: scene.to_string(),
                duration: duration.max(1e-3),
                from: time,
                last: time,
                watched: 0.0,
            });
            return;
        }
        if time < run.last - 0.5 {
            // The scene's loop wrapped (playing never jumps back otherwise): not a look-again.
            self.played(&run.scene, run.from, run.duration);
            let covered = covered_length(self.pass.get(&run.scene).map_or(&[][..], Vec::as_slice));
            if covered / run.duration >= THROUGH_SHARE {
                self.push(json!({ "kind": "through", "scene": run.scene }));
            }
            self.pass.insert(run.scene.clone(), Vec::new());
            self.run = Some(Run {
                watched: run.watched + (run.duration - run.from),
                from: time,
                last: time,
                ..run
            });
            return;
        }
        let watched = run.watched + (time - run.from);
        if let Some(open) = self.run.as_mut() {
            open.last = time;
        }
        // A landing that plays long enough ends its chain.
        if self.jump.is_some() && watched >= CHAIN_WATCH {
            self.keep_jump();
        }
    }

    /// Playing stops at `time`.
    pub fn stop(&mut self, time: f64, now: Instant) {
        let Some(scene) = self.run.as_ref().map(|r| r.scene.clone()) else {
            return;
        };
        let watched = self.close_run(time);
        self.stopped = Some(Stopped {
            scene,
            time,
            at: now,
            watched,
        });
    }

    fn take_now(&mut self, final_send: bool) -> Due {
        if final_send {
            self.keep_jump();
        }
        if self.waiting.is_empty() || self.project_id.is_empty() {
            return Due::Nothing;
        }
        Due::Send {
            project_id: self.project_id.clone(),
            entries: std::mem::take(&mut self.waiting),
        }
    }

    /// What to send now. A jump whose landing played less than `CHAIN_WATCH` s may still grow
    /// into a chain, so it waits for the next play, unless `final_send` (the window goes to the
    /// back). At most one send each `SEND_GAP`, except a final one.
    pub fn take_due(&mut self, now: Instant, final_send: bool) -> Due {
        if !final_send
            && let Some(sent) = self.last_sent
            && now.duration_since(sent) < SEND_GAP
        {
            if self.waiting.is_empty() {
                return Due::Nothing;
            }
            let wait = SEND_GAP - now.duration_since(sent);
            self.retry_after = Some(wait);
            return Due::Later(wait);
        }
        self.retry_after = None;
        let due = self.take_now(final_send);
        if matches!(due, Due::Send { .. }) {
            self.last_sent = Some(now);
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(due: &Due) -> Vec<String> {
        match due {
            Due::Send { entries, .. } => entries
                .iter()
                .map(|e| e["kind"].as_str().unwrap_or("").to_string())
                .collect(),
            _ => Vec::new(),
        }
    }

    #[test]
    fn played_skipped_replayed_paused_and_through_are_logged() {
        let t0 = Instant::now();
        let at = |secs: f64| t0 + Duration::from_secs_f64(secs);
        let mut log = ViewingLog::default();
        // Play 0 to 3 s, then jump back to 1 s (a look-again), play to 4 s and stop.
        log.play("p1", "s1", 0.0, 10.0, 7, at(0.0));
        log.tick("s1", 3.0, 10.0);
        log.stop(3.0, at(3.0));
        log.play("p1", "s1", 1.0, 10.0, 7, at(3.0));
        log.tick("s1", 4.0, 10.0);
        log.stop(4.0, at(6.0));
        // Paused 2 s at the same place, then a short landing chain forward: 4 -> 6 -> 8 is one skip.
        log.play("p1", "s1", 4.0, 10.0, 7, at(8.0));
        log.stop(4.0, at(8.0));
        log.play("p1", "s1", 6.0, 10.0, 7, at(8.0));
        log.tick("s1", 6.2, 10.0);
        log.stop(6.2, at(8.2));
        log.play("p1", "s1", 8.0, 10.0, 7, at(8.2));
        log.tick("s1", 9.5, 10.0);
        let due = log.take_due(at(9.0), false);
        assert_eq!(
            kinds(&due),
            ["played", "again", "played", "pause", "played", "skip"]
        );
        let Due::Send {
            project_id,
            entries,
        } = &due
        else {
            panic!("a batch");
        };
        assert_eq!(project_id, "p1");
        assert_eq!(entries[1]["a"], 1.0);
        assert_eq!(entries[1]["b"], 3.0);
        assert_eq!(entries[3]["s"], 2.0);
        assert_eq!(
            (entries[5]["a"].as_f64(), entries[5]["b"].as_f64()),
            (Some(4.0), Some(8.0))
        );
        assert_eq!(entries[0]["rev"], 7);

        // The loop wraps: never a look-again; a play-through once most of the scene played.
        log.tick("s1", 0.2, 10.0);
        log.tick("s1", 9.8, 10.0);
        log.tick("s1", 0.1, 10.0);
        log.stop(0.1, at(10.0));
        // Within SEND_GAP of the last send it waits its turn; a final send goes now.
        assert!(matches!(log.take_due(at(10.0), false), Due::Later(_)));
        assert_eq!(
            kinds(&log.take_due(at(10.0), true)),
            ["played", "played", "through"]
        );
    }

    #[test]
    fn another_project_gets_what_waits_for_the_last_one() {
        let t0 = Instant::now();
        let mut log = ViewingLog::default();
        log.play("p1", "s1", 0.0, 10.0, 1, t0);
        log.tick("s1", 2.0, 10.0);
        log.stop(2.0, t0);
        let earlier = log.play("p2", "s9", 0.0, 5.0, 3, t0);
        let Some(Due::Send {
            project_id,
            entries,
        }) = earlier
        else {
            panic!("the first project's entries");
        };
        assert_eq!((project_id.as_str(), entries.len()), ("p1", 1));
        assert!(log.running());
        assert_eq!(log.take_due(t0, true), Due::Nothing);
    }
}
