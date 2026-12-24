//! Finds a project by the name a person or an agent calls it.

use super::ProjectStore;
use crate::error::StoreResult;

impl ProjectStore {
    /// The ids of the projects `said` can mean: the one with that id, else every one with that
    /// name that is not in the archive, in any case.
    pub async fn projects_meant(&self, said: &str) -> StoreResult<Vec<String>> {
        let name = said.trim().to_lowercase();
        self.read(|state| {
            let projects = &state.projects;
            if projects.iter().any(|p| p.document.id == said) {
                return Ok(vec![said.to_string()]);
            }
            Ok((projects.iter())
                .filter(|p| p.trashed_at.is_none())
                .filter(|p| p.document.name.trim().to_lowercase() == name)
                .map(|p| p.document.id.clone())
                .collect())
        })
        .await
    }
}
