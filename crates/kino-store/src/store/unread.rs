//! Projects in `store.json` that do not read: too many values, a number out of range, a broken
//! layer. They are named with the reason, and their text stays in the file as it was.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use kino_schema::{FolderRecord, ProjectRecord, SchemaError, parse_store_project};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

use super::{CachedStoreState, ProjectStore};
use crate::error::{StoreError, StoreResult};
use crate::media::{MediaProjectRef, is_valid_media_id};

/// One project that does not read, as an agent sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnreadProject {
    /// `None` when not even its id reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    pub reason: String,
}

/// An [`UnreadProject`] with its own text from the file.
#[derive(Debug, Clone)]
pub(super) struct KeptProject {
    pub(super) shown: UnreadProject,
    /// Its place in the file's list.
    pub(super) at: usize,
    /// The id belongs to a project that does read.
    twin: bool,
    folder_id: Option<String>,
    pub(super) text: Arc<Box<RawValue>>,
}

type Fields = BTreeMap<String, Box<RawValue>>;

/// The fields of a JSON object, each still as text, so one bad value does not hide the others.
fn fields(text: &str) -> Fields {
    serde_json::from_str(text).unwrap_or_default()
}

fn word(fields: &Fields, key: &str) -> Option<String> {
    serde_json::from_str(fields.get(key)?.get()).ok()
}

impl KeptProject {
    pub(super) fn new(text: Box<RawValue>, at: usize, twin: bool, reason: String) -> Self {
        let project = fields(text.get());
        let document = project
            .get("document")
            .map(|document| fields(document.get()))
            .unwrap_or_default();
        let name = word(&document, "name").filter(|name| !name.trim().is_empty());
        Self {
            shown: UnreadProject {
                id: word(&document, "id"),
                name: name.unwrap_or_else(|| format!("project {} in the file", at + 1)),
                reason,
            },
            at,
            twin,
            folder_id: word(&project, "folderId"),
            text: Arc::new(text),
        }
    }

    pub(super) fn is(&self, id: &str) -> bool {
        self.shown.id.as_deref() == Some(id)
    }

    pub(super) fn error(&self) -> StoreError {
        StoreError::project_unreadable(&self.shown.name, &self.shown.reason)
    }

    /// The media its text names, so that deleting another project never takes them away.
    pub(super) fn media(&self) -> MediaProjectRef {
        let ids: BTreeSet<&str> = (self.text.get().split("/api/media/").skip(1))
            .filter_map(|rest| {
                let end = rest
                    .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '.')))
                    .unwrap_or(rest.len());
                Some(&rest[..end]).filter(|id| is_valid_media_id(id))
            })
            .collect();
        let id = (self.shown.id.clone()).filter(|_| !self.twin);
        MediaProjectRef {
            id: id.unwrap_or_else(|| format!("unread:{}", self.at)),
            media_ids: ids.into_iter().map(str::to_string).collect(),
        }
    }
}

/// A project of the file: read, or kept as its text.
pub(super) enum Stored {
    Read {
        record: Box<ProjectRecord>,
        /// The document's own text, when it is already in today's version.
        document: Option<Box<RawValue>>,
    },
    Unread(KeptProject),
}

#[derive(Deserialize)]
struct DocumentText {
    document: Box<RawValue>,
}

/// Reads one project of the file. `seen` holds the ids read so far.
pub(super) fn read_project(
    text: Box<RawValue>,
    at: usize,
    folders: &[FolderRecord],
    seen: &mut HashSet<String>,
) -> Stored {
    let read = || -> Result<(ProjectRecord, bool), SchemaError> {
        let value: Value = serde_json::from_str(text.get())?;
        let version = value.pointer("/document/version").and_then(Value::as_u64);
        let old = version.is_some_and(|v| v != u64::from(kino_schema::DOCUMENT_VERSION));
        Ok((parse_store_project(value, folders)?, old))
    };
    match read() {
        Ok((record, _)) if seen.contains(&record.document.id) => {
            let reason = "Another project in the file has the same id.".to_string();
            Stored::Unread(KeptProject::new(text, at, true, reason))
        }
        Ok((record, old)) => {
            seen.insert(record.document.id.clone());
            let document = (!old)
                .then(|| serde_json::from_str::<DocumentText>(text.get()).ok())
                .flatten()
                .map(|kept| kept.document);
            Stored::Read {
                record: Box::new(record),
                document,
            }
        }
        Err(why) => Stored::Unread(KeptProject::new(text, at, false, why.to_string())),
    }
}

impl CachedStoreState {
    /// Refuses with the reason when `id` is a project that does not read.
    pub(super) fn refuse_unread(&self, id: &str) -> StoreResult<()> {
        let read = self.projects.iter().any(|p| p.document.id == id);
        match self.unread.iter().find(|kept| !read && kept.is(id)) {
            Some(kept) => Err(kept.error()),
            None => Ok(()),
        }
    }

    /// A folder that is gone would be one more thing wrong with the project in it.
    pub(super) fn refuse_folder_of_unread(&self, folder: &str) -> StoreResult<()> {
        let inside = |kept: &&KeptProject| kept.folder_id.as_deref() == Some(folder);
        match self.unread.iter().find(inside) {
            Some(kept) => Err(kept.error()),
            None => Ok(()),
        }
    }
}

impl ProjectStore {
    /// The projects of the file that do not read, each with the reason.
    pub async fn list_unread_projects(&self) -> StoreResult<Vec<UnreadProject>> {
        self.read(|state| Ok(state.unread.iter().map(|kept| kept.shown.clone()).collect()))
            .await
    }
}
