//! What the workspace tells the person through system notifications
//! (`frontend/dashboard/useDashboardWatchers.js`): a new "needs you" item (a request, with a
//! sound), a render that failed (an error) and, when Settings turns it on, an agent that went
//! quiet for 30 seconds while kino was in the background. Items already there when kino opened
//! are not told again.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use kino_platform::notify::NotifyKind;

use crate::state::AppState;

/// How long an agent stays quiet before the quiet notice.
pub const QUIET_AFTER: Duration = Duration::from_secs(30);
/// The most quiet notices remembered, oldest forgotten first.
const QUIET_TOLD_LIMIT: usize = 200;

/// One notification to post.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub kind: NotifyKind,
    pub title: String,
    pub body: String,
}

#[derive(Default)]
pub struct Notices {
    /// The needs and failed renders seen so far; `None` until the first sync.
    needs: Option<HashSet<String>>,
    failed: Option<HashSet<String>>,
    /// Agents that stopped working, and when.
    stopped: HashMap<String, Instant>,
    working: HashSet<String>,
    quiet_told: Vec<String>,
}

impl Notices {
    /// The notices a new workspace state brings. Call after every sync.
    pub fn observe(&mut self, state: &AppState, now: Instant) -> Vec<Notice> {
        let mut out = Vec::new();
        // Stop ids repeat across projects (each has its S1), so the project is part of the key.
        let key = |item: &crate::state::NeedsItem| format!("{}/{}", item.project_id, item.id);
        let needs: HashSet<String> = state.needs_items.iter().map(key).collect();
        if let Some(seen) = &self.needs {
            for item in state
                .needs_items
                .iter()
                .filter(|item| !seen.contains(&key(item)))
            {
                // Another project's item carries that project's name as its detail.
                let (place, body) = if item.elsewhere {
                    (format!(" in {}", item.detail), String::new())
                } else {
                    (
                        String::new(),
                        item.detail.lines().next().unwrap_or_default().to_string(),
                    )
                };
                out.push(Notice {
                    kind: NotifyKind::Request,
                    title: format!("{} needs you{place}", item.label),
                    body,
                });
            }
        }
        self.needs = Some(needs);
        let failed: HashSet<String> = state
            .renders
            .iter()
            .filter(|r| !r.succeeded)
            .map(|r| r.id.clone())
            .collect();
        if let Some(seen) = &self.failed {
            for render in state
                .renders
                .iter()
                .filter(|r| !r.succeeded && !seen.contains(&r.id))
            {
                out.push(Notice {
                    kind: NotifyKind::Error,
                    title: format!("{} render failed", render.format_label),
                    body: "The render stopped.".to_string(),
                });
            }
        }
        self.failed = Some(failed);
        let working: HashSet<String> = state
            .crew
            .iter()
            .filter(|m| m.working)
            .map(|m| m.id.clone())
            .collect();
        for id in self.working.difference(&working) {
            self.stopped.insert(id.clone(), now);
        }
        for id in &working {
            self.stopped.remove(id);
        }
        self.working = working;
        out
    }

    /// True while an agent's quiet notice is still to come.
    pub fn quiet_pending(&self) -> bool {
        !self.stopped.is_empty()
    }

    /// The quiet notices due at `now`: agents still stopped for `QUIET_AFTER`, not held or
    /// waiting on the person, each told once.
    pub fn due_quiet(&mut self, state: &AppState, now: Instant) -> Vec<Notice> {
        if state.held || !state.needs_items.is_empty() {
            self.stopped.clear();
            return Vec::new();
        }
        let due: Vec<String> = self
            .stopped
            .iter()
            .filter(|(_, at)| now.duration_since(**at) >= QUIET_AFTER)
            .map(|(id, _)| id.clone())
            .collect();
        let mut out = Vec::new();
        for id in due {
            let at = self.stopped.remove(&id);
            let Some(member) = state.crew.iter().find(|m| m.id == id && !m.held) else {
                continue;
            };
            let key = format!("{id}/{at:?}");
            if self.quiet_told.contains(&key) {
                continue;
            }
            self.quiet_told.push(key);
            if self.quiet_told.len() > QUIET_TOLD_LIMIT {
                self.quiet_told.remove(0);
            }
            let what = if member.task_summary.is_empty() {
                member.status.clone()
            } else {
                member.task_summary.clone()
            };
            out.push(Notice {
                kind: NotifyKind::Quiet,
                title: "kino".into(),
                body: format!("Agent {} went quiet: {what}", member.index + 1),
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{CrewMember, NeedsItem, RenderRecord};

    fn need(id: &str) -> NeedsItem {
        NeedsItem {
            id: id.into(),
            label: id.into(),
            detail: "Approve the cut\nmore".into(),
            kind: "stop".into(),
            project_id: "p1".into(),
            elsewhere: false,
        }
    }

    #[test]
    fn new_needs_failed_renders_and_quiet_agents_are_told_once() {
        let start = Instant::now();
        let mut state = AppState::demo_populated();
        state.needs_items = vec![need("S1")];
        state.renders.clear();
        state.crew = vec![CrewMember {
            id: "a1".into(),
            index: 0,
            status: "done".into(),
            working: true,
            held: false,
            watched: false,
            task_summary: "made the title".into(),
            ..CrewMember::default()
        }];
        state.held = false;
        let mut notices = Notices::default();
        // What was there when kino opened is not told.
        assert!(notices.observe(&state, start).is_empty());
        state.needs_items.push(need("S2"));
        state.renders.push(RenderRecord {
            id: "r1".into(),
            format_label: "MP4".into(),
            output_path: String::new(),
            size_label: String::new(),
            created_label: String::new(),
            succeeded: false,
        });
        let told = notices.observe(&state, start);
        assert_eq!(told.len(), 2);
        assert_eq!(
            (told[0].kind, told[0].title.as_str(), told[0].body.as_str()),
            (NotifyKind::Request, "S2 needs you", "Approve the cut")
        );
        assert_eq!(
            (told[1].kind, told[1].title.as_str()),
            (NotifyKind::Error, "MP4 render failed")
        );
        assert!(notices.observe(&state, start).is_empty());
        // Another project's S1 is its own stop, told with that project's name.
        state.needs_items.push(NeedsItem {
            project_id: "p2".into(),
            detail: "Launch promo".into(),
            elsewhere: true,
            ..need("S1")
        });
        let told = notices.observe(&state, start);
        assert_eq!(told.len(), 1);
        assert_eq!(
            (told[0].title.as_str(), told[0].body.as_str()),
            ("S1 needs you in Launch promo", "")
        );
        // The agent stops; quiet comes only after 30 s, once, and not while something needs the person.
        state.needs_items.clear();
        state.crew[0].working = false;
        notices.observe(&state, start);
        assert!(notices.quiet_pending());
        assert!(
            notices
                .due_quiet(&state, start + Duration::from_secs(5))
                .is_empty()
        );
        let quiet = notices.due_quiet(&state, start + QUIET_AFTER);
        assert_eq!(quiet.len(), 1);
        assert_eq!(quiet[0].body, "Agent 1 went quiet: made the title");
        assert!(
            notices
                .due_quiet(&state, start + QUIET_AFTER * 2)
                .is_empty()
        );
    }
}
