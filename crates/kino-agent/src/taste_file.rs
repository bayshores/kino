//! What the person said yes and no to among found songs (`<data>/song-taste.json`) and found sound
//! effects (`<data>/sound-taste.json`).
//!
//! A yes carries over to every project. A no counts only in the project where it was said: what did
//! not fit one video can be right for another, and a no says nothing about why it did not fit.

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::Mutex;

use serde_json::{Value, json};

/// Yeses kept, the oldest dropped first.
const LIKED_KEPT: usize = 60;
/// Noes kept over all projects, the oldest dropped first. More than the yeses, as each counts in
/// one project only.
const REJECTED_KEPT: usize = 120;

/// One taste write at a time.
static WRITES: Mutex<()> = Mutex::new(());

/// Songs or sounds the person said yes and no to, newest first.
#[derive(Debug, Clone, Default)]
pub(crate) struct Taste {
    pub liked: Vec<Value>,
    pub rejected: Vec<Value>,
}

/// Both lists as saved, of every project: nothing when the file is missing or bad.
fn saved(file: &Path) -> Taste {
    let Some(saved) = fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    else {
        return Taste::default();
    };
    let list = |key: &str| saved[key].as_array().cloned().unwrap_or_default();
    Taste {
        liked: list("liked"),
        rejected: list("rejected"),
    }
}

/// The person's taste as `project` sees it: every yes, and the noes said in this project. A no
/// here hides a yes to the same one from elsewhere. An old no with no project counts nowhere.
pub(crate) fn read(file: &Path, project: &str) -> Taste {
    let mut taste = saved(file);
    let mut seen = HashSet::new();
    let mut first = |entry: &Value| {
        let id = entry["id"].as_str();
        id.is_some_and(|id| seen.insert(id.to_string()))
    };
    taste
        .rejected
        .retain(|entry| entry["project"].as_str() == Some(project) && first(entry));
    taste.liked.retain(first);
    taste
}

/// Keeps `entry` as a yes (`liked`) or a no said in `project`: it moves to the front of that list
/// and takes back what was said about it in this project before.
pub(crate) fn mark(
    file: &Path,
    project: &str,
    liked: bool,
    mut entry: Value,
) -> std::io::Result<()> {
    let _one = WRITES.lock().unwrap_or_else(|e| e.into_inner());
    entry["project"] = json!(project);
    let mut taste = saved(file);
    for list in [&mut taste.liked, &mut taste.rejected] {
        list.retain(|old| old["id"] != entry["id"] || old["project"] != entry["project"]);
    }
    let list = if liked {
        &mut taste.liked
    } else {
        &mut taste.rejected
    };
    list.insert(0, entry);
    taste.liked.truncate(LIKED_KEPT);
    taste.rejected.truncate(REJECTED_KEPT);
    let lists = json!({ "liked": taste.liked, "rejected": taste.rejected });
    kino_store::write_atomic(file, &serde_json::to_vec(&lists)?).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_no_counts_in_its_own_project_and_a_yes_in_every_one() {
        let dir = std::env::temp_dir().join(format!("kino-taste-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("dir");
        let file = dir.join("taste.json");
        // Saved before noes had a project: counts nowhere.
        let old = json!({ "liked": [{ "id": "old-yes" }], "rejected": [{ "id": "old-no" }] });
        fs::write(&file, old.to_string()).expect("old file");
        let say = |project: &str, liked: bool, id: &str| {
            mark(&file, project, liked, json!({ "id": id })).expect("mark");
        };
        let heard = |project: &str| {
            let taste = read(&file, project);
            let ids = |list: &[Value]| -> Vec<String> {
                let id = |entry: &Value| entry["id"].as_str().unwrap_or("").to_string();
                list.iter().map(id).collect()
            };
            (ids(&taste.liked), ids(&taste.rejected))
        };
        say("one", false, "a");
        assert_eq!(heard("one"), (vec!["old-yes".into()], vec!["a".into()]));
        assert_eq!(heard("two"), (vec!["old-yes".into()], vec![]));
        // A yes elsewhere does not take back the no here, and no list names one twice.
        say("two", true, "a");
        say("three", true, "a");
        assert_eq!(heard("one"), (vec!["old-yes".into()], vec!["a".into()]));
        assert_eq!(
            heard("four"),
            (vec!["a".into(), "old-yes".into()], vec![]),
            "a yes carries over"
        );
        // Changing your mind in one project leaves the other projects as they were.
        say("two", false, "a");
        assert_eq!(heard("two"), (vec!["old-yes".into()], vec!["a".into()]));
        assert_eq!(heard("four").0, ["a", "old-yes"]);
        say("one", true, "a");
        assert_eq!(heard("one"), (vec!["a".into(), "old-yes".into()], vec![]));
        let _ = fs::remove_dir_all(&dir);
    }
}
