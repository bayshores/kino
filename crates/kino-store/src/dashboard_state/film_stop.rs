//! Filming where kino itself clicks and types, on a page or in a Mac app: Stop, pressed meanwhile,
//! makes that video ask again before the next one. A yes they give with no question is saved here.

use std::collections::BTreeMap;

use kino_schema::ApprovalPolicy;

use super::{
    ApprovalKindSpec, ApprovalRecord, ApprovalResult, DashboardFile, DashboardStateStore, FILM_APP,
    FILM_SITE, now_iso,
};
use crate::error::{StoreError, StoreResult};

/// Videos remembered as stopped while a page was filmed.
const STOPS_KEPT: usize = 50;

/// Whether a question of kind [`FILM_APP`] is about an app kino clicks and types in.
fn drives(kind: &str, targets: Option<&[String]>) -> bool {
    kind == FILM_APP && targets.is_some_and(|all| all.iter().any(|t| t.starts_with("drive:")))
}

impl ApprovalRecord {
    /// Whether it asks to click and type in a Mac app.
    pub(super) fn drives(&self) -> bool {
        (self.targets.iter().flatten()).any(|(kind, targets)| drives(kind, Some(targets)))
    }

    /// Whether it asks to film something kino itself clicks in.
    pub fn films_by_itself(&self) -> bool {
        self.drives() || self.all_kinds().iter().any(|kind| kind == FILM_SITE)
    }
}

impl DashboardFile {
    pub(super) fn stopped(&self, project_id: Option<&str>) -> bool {
        project_id.is_some_and(|id| self.filming_stopped.iter().any(|stopped| stopped == id))
    }

    /// The rule for `kind` in this video. "Record your screen: always" is no yes to click in an app.
    pub(super) fn policy(
        &self,
        project_id: Option<&str>,
        kind: &str,
        targets: Option<&[String]>,
    ) -> ApprovalPolicy {
        match self.settings.policy_for(kind) {
            ApprovalPolicy::Allow if drives(kind, targets) => ApprovalPolicy::Ask,
            ApprovalPolicy::Allow if kind == FILM_SITE && self.stopped(project_id) => {
                ApprovalPolicy::Ask
            }
            policy => policy,
        }
    }
}

impl DashboardStateStore {
    /// The person pressed Stop while kino filmed a page or an app: every yes to film one for this
    /// video is used up, and the next time asks, whatever the rule.
    pub async fn stop_filming(&self, project_id: &str) -> StoreResult<()> {
        let _held = self.begin_change()?;
        {
            let mut inner = self.inner.lock().expect("dashboard lock poisoned");
            let saved = &mut inner.saved;
            let yeses = (saved.approvals.iter_mut())
                .filter(|a| a.status == "allowed" && a.project_id.as_deref() == Some(project_id))
                .filter(|a| a.films_by_itself());
            for yes in yeses {
                yes.used = Some(true);
            }
            saved.filming_stopped.retain(|id| id != project_id);
            saved.filming_stopped.push(project_id.to_string());
            let old = saved.filming_stopped.len().saturating_sub(STOPS_KEPT);
            saved.filming_stopped.drain(..old);
        }
        self.persist().await
    }

    /// The person asked for this film themselves, in the app: that is their yes for this video,
    /// saved like an answered question. A question about the same thing that waits is answered by it.
    pub async fn film_by_person(
        &self,
        project_id: &str,
        film: ApprovalKindSpec,
    ) -> StoreResult<ApprovalRecord> {
        let _held = self.begin_change()?;
        let (yes, before) = {
            let mut inner = self.inner.lock().expect("dashboard lock poisoned");
            let saved = &mut inner.saved;
            let targets = film.targets.unwrap_or_default();
            let policy = saved.policy(Some(project_id), &film.kind, Some(&targets));
            if policy == ApprovalPolicy::Deny {
                let rule = match film.kind.as_str() {
                    FILM_APP => "Record your screen",
                    _ => "Film a web page",
                };
                let why = format!("“{rule}” is set to Never. Change that in Settings first.");
                return Err(StoreError::dashboard(400, why));
            }
            let before = saved.clone();
            let about = |a: &ApprovalRecord| {
                a.project_id.as_deref() == Some(project_id)
                    && (a.targets.iter().flatten()).any(|(k, t)| *k == film.kind && *t == targets)
            };
            let waiting = (saved.approvals.iter()).position(|a| a.status == "pending" && about(a));
            let mut yes = match waiting {
                Some(at) => saved.approvals.remove(at),
                None => {
                    let id = format!("Q{}", saved.next_approval);
                    saved.next_approval += 1;
                    ApprovalRecord {
                        id,
                        kind: film.kind.clone(),
                        kinds: vec![film.kind.clone()],
                        project_id: Some(project_id.to_string()),
                        verb: "project".to_string(),
                        input: None,
                        r#match: String::new(),
                        client: None,
                        agent: None,
                        targets: Some(BTreeMap::from([(film.kind, targets)])),
                        rev: None,
                        summary: film.summary,
                        status: String::new(),
                        spec: film.spec,
                        resend: false,
                        used: None,
                        created_at: now_iso(),
                        answered_at: None,
                        note: String::new(),
                        always: None,
                        via: None,
                        words: None,
                        result: None,
                        extra: BTreeMap::new(),
                    }
                }
            };
            yes.status = "allowed".to_string();
            yes.answered_at = Some(now_iso());
            yes.via = Some("dashboard".to_string());
            yes.result = Some(ApprovalResult {
                text: "The person asked for this film themselves.".to_string(),
                is_error: false,
                job: None,
            });
            saved.filming_stopped.retain(|id| id != project_id);
            saved.keep_approval(yes.clone());
            (yes, before)
        };
        if let Err(error) = self.persist().await {
            self.inner.lock().expect("dashboard lock poisoned").saved = before;
            return Err(error);
        }
        Ok(yes.public_copy())
    }

    /// Whether they pressed Stop, and allowed no page or app since.
    pub fn filming_stopped(&self, project_id: &str) -> bool {
        self.refresh();
        let inner = self.inner.lock().expect("dashboard lock poisoned");
        inner.saved.stopped(Some(project_id))
    }
}
