//! Filming where kino itself clicks and types, on a page or in a Mac app: Stop, pressed meanwhile,
//! makes that video ask again before the next one.

use kino_schema::ApprovalPolicy;

use super::{ApprovalRecord, DashboardFile, DashboardStateStore, FILM_APP, FILM_SITE};
use crate::error::StoreResult;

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

    /// Whether they pressed Stop, and allowed no page or app since.
    pub fn filming_stopped(&self, project_id: &str) -> bool {
        self.refresh();
        let inner = self.inner.lock().expect("dashboard lock poisoned");
        inner.saved.stopped(Some(project_id))
    }
}
