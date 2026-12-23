//! What kino tells the person through system notifications, and what a click on one means: a
//! question that waits (with its answers as buttons), a saved video, a video that did not save,
//! and an agent that finished 30 seconds ago. The bridge asks after every sync, so this also
//! works with the window closed. What was already waiting when kino opened is not told again.
//!
//! Every notification carries a `NoticeSource`: the exact question (project id and item id) it
//! shows. `read_answer` turns a click back into one step for that question and never guesses: a
//! button it does not know opens the project instead of answering.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kino_platform::notify::{
    MAX_NOTIFY_BUTTONS, Notification, NotifyAction, NotifyAnswer, NotifyButton, NotifyKind,
    NotifyPermission, NotifyReply, notification_tag,
};
use serde::{Deserialize, Serialize};

use crate::state::{
    CrewMember, DecisionKind, DecisionTarget, NeedsItem, ProjectMeta, format_short_time,
};

/// How long an agent stays quiet before the quiet notice.
pub const QUIET_AFTER: Duration = Duration::from_secs(30);
/// The most letters of a question or a reason in a notification.
const BODY_LIMIT: usize = 140;
/// The most letters on a button; macOS cuts longer ones.
const BUTTON_LIMIT: usize = 40;

/// What a notification is about. It travels with the notification as text, so a click still
/// names its question after kino was restarted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "about", rename_all = "snake_case")]
pub enum NoticeSource {
    /// One waiting question.
    Question {
        kind: DecisionKind,
        target: DecisionTarget,
    },
    /// A video file kino saved.
    Saved { project_id: String, path: PathBuf },
    /// Something to look at in a project, with nothing to answer from here.
    Project { project_id: String },
}

impl NoticeSource {
    pub fn project_id(&self) -> &str {
        match self {
            Self::Question { target, .. } => &target.project_id,
            Self::Saved { project_id, .. } | Self::Project { project_id } => project_id,
        }
    }

    fn to_text(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// `None` for text this version of kino did not write.
    pub fn read(text: &str) -> Option<Self> {
        serde_json::from_str(text).ok()
    }
}

/// What to do about a click on a notification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoticeStep {
    /// Bring kino forward on this project.
    Open {
        project_id: String,
    },
    /// Answer exactly this question; the fields are those of `UiCommand::AnswerDecision`.
    Answer {
        target: DecisionTarget,
        kind: DecisionKind,
        choice_index: Option<usize>,
        approved: Option<bool>,
        note: Option<String>,
    },
    Play {
        project_id: String,
        path: PathBuf,
    },
    ShowInFinder {
        project_id: String,
        path: PathBuf,
    },
}

impl NoticeStep {
    pub fn project_id(&self) -> &str {
        match self {
            Self::Answer { target, .. } => &target.project_id,
            Self::Open { project_id }
            | Self::Play { project_id, .. }
            | Self::ShowInFinder { project_id, .. } => project_id,
        }
    }
}

/// The step a click asks for. An unknown button, an empty reply and a button that does not
/// belong to its question open the project; nothing is ever answered by default.
pub fn read_answer(answer: &NotifyAnswer) -> Option<NoticeStep> {
    let source = NoticeSource::read(&answer.source)?;
    let open = NoticeStep::Open {
        project_id: source.project_id().to_string(),
    };
    Some(match (source, &answer.action) {
        (NoticeSource::Question { kind, target }, action) => {
            let (choice_index, approved, note) = match (kind, action) {
                (DecisionKind::Approval, NotifyAction::Button(id)) if id == "allow" => {
                    (None, Some(true), None)
                }
                (DecisionKind::Approval, NotifyAction::Button(id)) if id == "deny" => {
                    (None, Some(false), None)
                }
                (DecisionKind::Approval, _) => return Some(open),
                (DecisionKind::Stop, NotifyAction::Button(id)) if id == "approve" => {
                    (None, Some(true), None)
                }
                (DecisionKind::Stop, NotifyAction::Button(id)) if id == "redo" => {
                    (None, Some(false), None)
                }
                (DecisionKind::Stop, NotifyAction::Button(_)) => return Some(open),
                (_, NotifyAction::Button(id)) => {
                    let picked = id
                        .strip_prefix("pick-")
                        .and_then(|n| n.parse::<usize>().ok())
                        .filter(|n| *n < MAX_NOTIFY_BUTTONS);
                    if picked.is_none() {
                        return Some(open);
                    }
                    (picked, Some(true), None)
                }
                (_, NotifyAction::Reply(words)) if !words.trim().is_empty() => {
                    (None, Some(false), Some(words.trim().to_string()))
                }
                (_, NotifyAction::Reply(_) | NotifyAction::Open) => return Some(open),
            };
            NoticeStep::Answer {
                target,
                kind,
                choice_index,
                approved,
                note,
            }
        }
        (NoticeSource::Saved { project_id, path }, NotifyAction::Button(id)) if id == "play" => {
            NoticeStep::Play { project_id, path }
        }
        (NoticeSource::Saved { project_id, path }, NotifyAction::Button(id)) if id == "finder" => {
            NoticeStep::ShowInFinder { project_id, path }
        }
        _ => open,
    })
}

/// What a sync showed, as far as notifications care.
pub struct NoticeView<'a> {
    pub projects: &'a [ProjectMeta],
    pub needs: &'a [NeedsItem],
    pub crew: &'a [CrewMember],
    pub held: bool,
    pub open_project_id: &'a str,
}

/// What changed since the last sync.
#[derive(Debug, Default)]
pub struct NoticeChange {
    pub post: Vec<Notification>,
    /// Tags of questions that no longer wait, to take away if still shown.
    pub answered: Vec<String>,
}

/// The most notices kept while macOS asks whether kino may notify; older ones are dropped.
const MAX_WAITING: usize = 8;

impl NoticeChange {
    /// Whether what is to be told has to wait: macOS did not say yet whether kino may. Then only
    /// what still waits for the person is kept, the newest first to stay.
    pub fn waits_for(&mut self, permission: NotifyPermission) -> bool {
        self.post.retain(|n| !self.answered.contains(&n.tag));
        let waits = matches!(
            permission,
            NotifyPermission::NotAsked | NotifyPermission::Unknown
        );
        if waits {
            let old = self.post.len().saturating_sub(MAX_WAITING);
            self.post.drain(..old);
        }
        waits && !self.post.is_empty()
    }
}

#[derive(Default)]
pub struct Notices {
    /// The tags of the needs in the last sync; `None` until the first one.
    needs: Option<HashSet<String>>,
    /// Agents that stopped working, and when.
    stopped: HashMap<String, Instant>,
    working: HashSet<String>,
    /// The last sync, for the quiet notices due between two syncs.
    crew: Vec<CrewMember>,
    waiting_on_person: bool,
    open_project_id: String,
}

impl Notices {
    /// What a new workspace state brings. Call after every sync.
    pub fn observe(&mut self, view: &NoticeView<'_>, now: Instant) -> NoticeChange {
        let mut change = NoticeChange::default();
        let needs: HashSet<String> = view.needs.iter().map(need_tag).collect();
        if let Some(seen) = &self.needs {
            for item in view.needs.iter().filter(|n| !seen.contains(&need_tag(n))) {
                let name = view
                    .projects
                    .iter()
                    .find(|p| p.id == item.project_id)
                    .map_or("", |p| p.title.as_str());
                change.post.push(question_notice(item, name));
            }
            change.answered = seen.difference(&needs).cloned().collect();
        }
        self.needs = Some(needs);
        let working: HashSet<String> = view
            .crew
            .iter()
            .filter(|m| m.working)
            .map(|m| m.id.clone())
            .collect();
        for id in self.working.difference(&working) {
            self.stopped.insert(id.clone(), now);
        }
        self.stopped.retain(|id, _| !working.contains(id));
        self.working = working;
        self.waiting_on_person = view.held || !view.needs.is_empty();
        if self.stopped.is_empty() {
            self.crew.clear();
        } else {
            self.crew = view.crew.to_vec();
            self.open_project_id = view.open_project_id.to_string();
        }
        change
    }

    /// When `due_quiet` has something to say next; `None` while no agent just stopped.
    pub fn quiet_at(&self) -> Option<Instant> {
        self.stopped.values().min().map(|at| *at + QUIET_AFTER)
    }

    /// The quiet notices due at `now`: agents still stopped for `QUIET_AFTER`, not held or
    /// waiting on the person, each told once.
    pub fn due_quiet(&mut self, now: Instant) -> Vec<Notification> {
        if self.waiting_on_person {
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
            self.stopped.remove(&id);
            let Some(member) = self.crew.iter().find(|m| m.id == id && !m.held) else {
                continue;
            };
            let what = if member.task_summary.is_empty() {
                member.status.clone()
            } else {
                member.task_summary.clone()
            };
            out.push(Notification {
                kind: NotifyKind::Quiet,
                tag: notification_tag(NotifyKind::Quiet, &id),
                title: "kino".into(),
                body: format!("Agent {} finished: {what}", member.index + 1),
                source: NoticeSource::Project {
                    project_id: self.open_project_id.clone(),
                }
                .to_text(),
                buttons: Vec::new(),
                reply: None,
                picture: None,
            });
        }
        out
    }
}

/// Item ids repeat across projects (each has its C1), so the project is part of the tag.
fn need_tag(item: &NeedsItem) -> String {
    notification_tag(
        NotifyKind::Request,
        &format!("{}/{}", item.project_id, item.id),
    )
}

/// The kind of answer a waiting item takes; `None` when it takes none from a notification.
fn answer_kind(kind: &str) -> Option<DecisionKind> {
    Some(match kind {
        "material" | "stopped" => return None,
        "approval" => DecisionKind::Approval,
        "stop" => DecisionKind::Stop,
        "question" => DecisionKind::TryQuestion,
        "variants" => DecisionKind::Variants,
        "pick" => DecisionKind::Pick,
        _ => DecisionKind::TrySketch,
    })
}

/// What an approval asks, as one sentence: "Allow overwriting reel.mp4 with rev 3?".
pub(crate) fn approval_sentence(label: &str) -> String {
    if label.starts_with("Approve ") {
        format!("{label}?")
    } else {
        format!("Allow {label}?")
    }
}

fn question_notice(item: &NeedsItem, project: &str) -> Notification {
    let kind = answer_kind(&item.kind);
    let button = |id: String, title: &str| NotifyButton {
        id,
        title: shorten(title, BUTTON_LIMIT),
        ..NotifyButton::default()
    };
    let reply = |title: &str, placeholder: &str| {
        Some(NotifyReply {
            title: title.into(),
            placeholder: placeholder.into(),
        })
    };
    let (body, buttons, reply) = match kind {
        None => (item.label.clone(), Vec::new(), None),
        Some(DecisionKind::Approval) => (
            approval_sentence(&item.label),
            vec![
                NotifyButton {
                    needs_unlock: true,
                    ..button("allow".into(), "Allow")
                },
                button("deny".into(), "Deny"),
            ],
            None,
        ),
        Some(DecisionKind::Stop) => (
            crate::live_bridge::stop_headline("", &item.label),
            vec![
                button("approve".into(), "Approve"),
                button("redo".into(), "Redo"),
            ],
            reply("Say what to change", "What should change?"),
        ),
        Some(_) => (
            item.label.clone(),
            item.options
                .iter()
                .take(MAX_NOTIFY_BUTTONS)
                .enumerate()
                .map(|(i, name)| button(format!("pick-{i}"), name))
                .collect(),
            reply("Say it in your words", "Your answer"),
        ),
    };
    let source = match kind {
        Some(kind) => NoticeSource::Question {
            kind,
            target: DecisionTarget::new(item.project_id.clone(), item.id.clone()),
        },
        None => NoticeSource::Project {
            project_id: item.project_id.clone(),
        },
    };
    Notification {
        kind: NotifyKind::Request,
        tag: need_tag(item),
        title: format!("Your call on {}", project_words(project)),
        body: shorten(&body, BODY_LIMIT),
        source: source.to_text(),
        buttons,
        reply,
        picture: None,
    }
}

/// A finished export. `folder` is `None` for kino's own folder, which has no name people know.
pub fn saved_notice(
    project_id: &str,
    project: &str,
    path: &Path,
    folder: Option<&str>,
    secs: f64,
) -> Notification {
    let length = match secs.round() as u64 {
        0 => None,
        1 => Some("1 second".to_string()),
        whole @ 2..=59 => Some(format!("{whole} seconds")),
        _ => Some(format!("{} long", format_short_time(secs))),
    };
    let body = match (length, folder) {
        (Some(length), Some(folder)) => format!("{length}, in {folder}."),
        (Some(length), None) => format!("{length}."),
        (None, Some(folder)) => format!("In {folder}."),
        (None, None) => String::new(),
    };
    let button = |id: &str, title: &str| NotifyButton {
        id: id.into(),
        title: title.into(),
        ..NotifyButton::default()
    };
    Notification {
        kind: NotifyKind::Saved,
        tag: notification_tag(NotifyKind::Saved, &path.display().to_string()),
        title: format!("{} is saved", project_words(project)),
        body,
        source: NoticeSource::Saved {
            project_id: project_id.into(),
            path: path.to_path_buf(),
        }
        .to_text(),
        buttons: vec![
            button("play", "Play it"),
            button("finder", "Show in Finder"),
        ],
        reply: None,
        picture: None,
    }
}

/// An export that stopped, with the engine's reason in plain words.
pub fn failed_notice(project_id: &str, project: &str, error: &str) -> Notification {
    Notification {
        kind: NotifyKind::Error,
        tag: notification_tag(NotifyKind::Error, project_id),
        title: format!("{} didn't save", project_words(project)),
        body: failure_words(error),
        source: NoticeSource::Project {
            project_id: project_id.into(),
        }
        .to_text(),
        buttons: vec![NotifyButton {
            id: "open".into(),
            title: "Open kino".into(),
            opens_app: true,
            ..NotifyButton::default()
        }],
        reply: None,
        picture: None,
    }
}

/// Why an export failed: plain words for the two reasons a person can fix, else the first
/// sentence of what the engine said.
fn failure_words(error: &str) -> String {
    let lower = error.to_lowercase();
    if ["no space left", "os error 28", "disk full"]
        .iter()
        .any(|sign| lower.contains(sign))
    {
        return "Your Mac's disk is full.".into();
    }
    if ["permission denied", "operation not permitted"]
        .iter()
        .any(|sign| lower.contains(sign))
    {
        return "macOS did not let kino write to that folder.".into();
    }
    let mut said = error.trim();
    while let Some(rest) = ["render error: ", "io error: ", "schema error: "]
        .iter()
        .find_map(|head| said.strip_prefix(head))
    {
        said = rest.trim();
    }
    let first = said.lines().next().unwrap_or("");
    let first = first.split(". ").next().unwrap_or(first);
    let first = first.trim_end_matches('.');
    let mut letters = first.chars();
    match letters.next() {
        Some(head) => shorten(
            &format!("{}{}.", head.to_uppercase(), letters.as_str()),
            BODY_LIMIT,
        ),
        None => "The export stopped.".into(),
    }
}

fn project_words(name: &str) -> &str {
    match name.trim() {
        "" => "your video",
        name => name,
    }
}

fn shorten(text: &str, limit: usize) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    if line.chars().count() <= limit {
        return line.to_string();
    }
    let cut: String = line.chars().take(limit - 1).collect();
    format!("{}\u{2026}", cut.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AppState;

    fn need(project: &str, id: &str, kind: &str, label: &str) -> NeedsItem {
        NeedsItem {
            id: id.into(),
            label: label.into(),
            detail: String::new(),
            kind: kind.into(),
            project_id: project.into(),
            elsewhere: false,
            options: Vec::new(),
        }
    }

    #[test]
    fn a_new_question_is_told_once_with_its_answers_and_a_quiet_agent_after_30_seconds() {
        let start = Instant::now();
        let mut project = AppState::demo_populated().project;
        project.id = "p1".into();
        project.title = "godspeed Trailer".into();
        let projects = [project];
        let mut needs = vec![need("p1", "C1", "stop", "Approve the plan?")];
        let mut crew = vec![CrewMember {
            id: "a1".into(),
            status: "done".into(),
            working: true,
            task_summary: "made the title".into(),
            ..CrewMember::default()
        }];
        let mut notices = Notices::default();
        let mut look = |needs: &[NeedsItem], crew: &[CrewMember]| {
            let view = NoticeView {
                projects: &projects,
                needs,
                crew,
                held: false,
                open_project_id: "p1",
            };
            let change = notices.observe(&view, start);
            (change, notices.quiet_at(), notices.due_quiet(start))
        };
        // What was there when kino opened is not told.
        assert!(look(&needs, &crew).0.post.is_empty());
        needs.push(NeedsItem {
            options: vec!["Let it ring out".into(), "Cut the title shorter".into()],
            ..need("p1", "T1", "question", "The song ends 2 seconds too early.")
        });
        let told = look(&needs, &crew).0.post;
        assert_eq!(told.len(), 1);
        assert_eq!(told[0].title, "Your call on godspeed Trailer");
        assert_eq!(told[0].body, "The song ends 2 seconds too early.");
        let titles: Vec<_> = told[0].buttons.iter().map(|b| b.title.as_str()).collect();
        assert_eq!(titles, ["Let it ring out", "Cut the title shorter"]);
        assert!(told[0].reply.is_some());
        // Until macOS has asked the person, a notice waits; it is not lost.
        let mut early = NoticeChange {
            post: told.clone(),
            answered: Vec::new(),
        };
        assert!(early.waits_for(NotifyPermission::NotAsked));
        assert_eq!(early.post.len(), 1);
        assert!(!early.waits_for(NotifyPermission::Allowed));
        // Another project's C1 is its own question; an answered one is taken away.
        needs[0].project_id = "p2".into();
        let (change, ..) = look(&needs, &crew);
        assert_eq!(change.post[0].tag, "kino-request-p2/C1");
        assert_eq!(change.post[0].title, "Your call on your video");
        assert_eq!(change.answered, ["kino-request-p1/C1"]);
        assert!(look(&needs, &crew).0.post.is_empty());
        // The agent stops: quiet comes only after 30 s, once, and not while a question waits.
        crew[0].working = false;
        let (_, quiet_at, due) = look(&[], &crew);
        assert_eq!((quiet_at, due.len()), (Some(start + QUIET_AFTER), 0));
        let quiet = notices.due_quiet(start + QUIET_AFTER);
        assert_eq!(quiet[0].body, "Agent 1 finished: made the title");
        assert!(notices.due_quiet(start + QUIET_AFTER * 2).is_empty());
    }

    #[test]
    fn a_click_answers_only_the_question_it_was_shown_with() {
        let click = |notice: &Notification, action: NotifyAction| {
            read_answer(&NotifyAnswer {
                source: notice.source.clone(),
                action,
            })
        };
        let button = |id: &str| NotifyAction::Button(id.into());
        let open = Some(NoticeStep::Open {
            project_id: "p1".into(),
        });
        let answer = |id: &str, kind, choice_index, approved, note: Option<&str>| {
            Some(NoticeStep::Answer {
                target: DecisionTarget::new("p1", id),
                kind,
                choice_index,
                approved: Some(approved),
                note: note.map(Into::into),
            })
        };

        let mut item = need("p1", "T3", "question", "Which ending?");
        item.options = ["One", "Two", "Three", "Four", "Five"]
            .map(Into::into)
            .into();
        let round = question_notice(&item, "Reel");
        assert_eq!(round.buttons.len(), 4);
        let kind = DecisionKind::TryQuestion;
        assert_eq!(
            click(&round, button("pick-1")),
            answer("T3", kind, Some(1), true, None)
        );
        assert_eq!(
            click(&round, NotifyAction::Reply(" slower ".into())),
            answer("T3", kind, None, false, Some("slower"))
        );
        // Nothing unclear is an answer.
        for unclear in ["pick-", "pick-4", "allow", "approve"] {
            assert_eq!(click(&round, button(unclear)), open, "{unclear}");
        }
        assert_eq!(click(&round, NotifyAction::Reply("  ".into())), open);
        assert_eq!(click(&round, NotifyAction::Open), open);

        // Allow needs an unlocked Mac; Deny does not.
        let approval = need("p1", "Q2", "approval", "overwriting reel.mp4 with rev 3");
        let approval = question_notice(&approval, "Reel");
        assert_eq!(approval.body, "Allow overwriting reel.mp4 with rev 3?");
        let locks: Vec<_> = approval.buttons.iter().map(|b| b.needs_unlock).collect();
        assert_eq!(locks, [true, false]);
        let kind = DecisionKind::Approval;
        assert_eq!(
            click(&approval, button("allow")),
            answer("Q2", kind, None, true, None)
        );
        assert_eq!(click(&approval, button("pick-0")), open);
        assert_eq!(click(&approval, NotifyAction::Reply("yes".into())), open);

        // Text from another version answers nothing.
        assert_eq!(
            read_answer(&NotifyAnswer {
                source: "p1".into(),
                action: button("allow"),
            }),
            None
        );
    }

    #[test]
    fn an_export_says_where_it_went_or_why_it_failed() {
        let saved = saved_notice(
            "p1",
            "Coastline test",
            Path::new("/m/Movies/c.mp4"),
            Some("Movies"),
            46.2,
        );
        assert_eq!(saved.title, "Coastline test is saved");
        assert_eq!(saved.body, "46 seconds, in Movies.");
        let step = read_answer(&NotifyAnswer {
            source: saved.source,
            action: NotifyAction::Button("play".into()),
        });
        assert_eq!(
            step,
            Some(NoticeStep::Play {
                project_id: "p1".into(),
                path: "/m/Movies/c.mp4".into()
            })
        );
        let full = failed_notice(
            "p1",
            "Reel",
            "io error: No space left on device (os error 28)",
        );
        assert_eq!(full.title, "Reel didn't save");
        assert_eq!(full.body, "Your Mac's disk is full.");
        assert_eq!(
            failure_words("render error: ffmpeg is missing. Install it."),
            "Ffmpeg is missing."
        );
    }
}
