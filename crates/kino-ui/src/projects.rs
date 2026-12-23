//! The person's videos: which ones Home lists and in what order, what can be done with one, and
//! the pictures kept of them. `home_shelf` draws them.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;

use gpui::RenderImage;

use crate::state::{AppState, ProjectMeta, ProjectsFilter};

/// What a person asks of the list of videos.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectsEvent {
    SetFilter(ProjectsFilter),
    FocusSearch,
    ClearSearch,
    OpenProject(String),
    DuplicateProject(String),
    TrashProject(String),
    RestoreProject(String),
    DeleteProjectForever(String),
}

/// Most video pictures kept in memory at once (each is 320 px wide, about 230 KB).
const POSTER_MEMORY_LIMIT: usize = 96;

/// Pictures of videos, keyed by project id. Each entry remembers which revision it shows; a
/// revision with no picture (every frame blank) is remembered too, so it is not asked for
/// again. The oldest entry is dropped past `POSTER_MEMORY_LIMIT`.
#[derive(Default)]
struct PosterMemory {
    entries: HashMap<String, (u64, Option<Arc<RenderImage>>)>,
    /// How far into the video its picture was taken, 0 to 1.
    taken_at: HashMap<String, f64>,
    order: VecDeque<String>,
    /// Videos drawn in the last pass whose current revision has no picture yet.
    wanted: Vec<(String, u64)>,
}

thread_local! {
    static POSTERS: RefCell<PosterMemory> = RefCell::new(PosterMemory::default());
}

/// The picture kept for a video, of any revision: an older picture stays up until the new
/// one is made.
pub fn cached_poster(project_id: &str) -> Option<Arc<RenderImage>> {
    POSTERS.with(|m| {
        m.borrow()
            .entries
            .get(project_id)
            .and_then(|(_, image)| image.clone())
    })
}

/// The picture for a video that is being drawn on screen. If none is kept for its current
/// revision, the video joins the wanted list that `take_wanted_poster` hands to the shell.
pub fn poster_on_screen(project: &ProjectMeta) -> Option<Arc<RenderImage>> {
    POSTERS.with(|m| {
        let mut memory = m.borrow_mut();
        let kept = memory.entries.get(&project.id).cloned();
        let current = kept.as_ref().is_some_and(|(rev, _)| *rev == project.rev);
        if !current && !memory.wanted.iter().any(|(id, _)| id == &project.id) {
            memory.wanted.push((project.id.clone(), project.rev));
        }
        kept.and_then(|(_, image)| image)
    })
}

/// How far into the video (0 to 1) its picture was taken, for a video opened from that picture.
pub(crate) fn picture_share(project_id: &str) -> Option<f64> {
    POSTERS.with(|m| m.borrow().taken_at.get(project_id).copied())
}

/// Whether the engine answered that this revision of a video has nothing to show yet.
pub(crate) fn has_nothing_to_show(project: &ProjectMeta) -> bool {
    POSTERS.with(|m| {
        let memory = m.borrow();
        memory
            .entries
            .get(&project.id)
            .is_some_and(|(rev, image)| *rev == project.rev && image.is_none())
    })
}

/// The first video on screen that still needs a picture. Clears the list, which the next
/// drawing pass fills again, so only videos the person can see are ever asked for.
pub fn take_wanted_poster() -> Option<(String, u64)> {
    POSTERS.with(|m| {
        let mut memory = m.borrow_mut();
        let first = memory.wanted.first().cloned();
        memory.wanted.clear();
        first
    })
}

/// Keeps the picture at `path` for a video revision (`None`: there is no picture for it).
/// Returns the images that left memory, for the caller to release from the window's atlas.
pub fn store_poster(project_id: &str, rev: u64, path: Option<&Path>) -> Vec<Arc<RenderImage>> {
    let decoded = path.and_then(crate::new_video::decode_poster_image);
    POSTERS.with(|m| {
        let mut memory = m.borrow_mut();
        let mut released = Vec::new();
        let share = path.and_then(kino_agent::look::list_poster_share);
        if let Some(share) = share.filter(|_| decoded.is_some()) {
            memory.taken_at.insert(project_id.to_string(), share);
        }
        let previous = memory
            .entries
            .remove(project_id)
            .and_then(|(_, image)| image);
        let image = match (decoded, previous) {
            (Some(new), old) => {
                released.extend(old);
                Some(new)
            }
            // No new picture: keep showing the older one.
            (None, old) => old,
        };
        memory.entries.insert(project_id.to_string(), (rev, image));
        memory.order.retain(|id| id != project_id);
        memory.order.push_back(project_id.to_string());
        while memory.order.len() > POSTER_MEMORY_LIMIT {
            if let Some(oldest) = memory.order.pop_front() {
                memory.taken_at.remove(&oldest);
                released.extend(memory.entries.remove(&oldest).and_then(|(_, image)| image));
            }
        }
        released
    })
}

/// The `motion::remember_place` key of a video's card picture: its editor grows out of it.
pub fn card_picture_key(project_id: &str) -> String {
    format!("card-picture:{project_id}")
}

/// The person's own videos: the open one, then the newest first.
pub fn newest_videos(state: &AppState, count: usize) -> Vec<&ProjectMeta> {
    let mut mine: Vec<&ProjectMeta> = state
        .projects
        .iter()
        .filter(|p| !p.trashed && !is_test_project(p))
        .collect();
    open_one_first(&mut mine, &state.project.id);
    mine.truncate(count);
    mine
}

/// The projects the filter and the search ask for: the open one first, then the newest. The name
/// of a folder finds all its videos, so the videos of one job stand together.
pub(crate) fn listed_videos(state: &AppState) -> Vec<&ProjectMeta> {
    let query = state.projects_query.trim().to_lowercase();
    let found = |words: &str| words.to_lowercase().contains(&query);
    let mut listed: Vec<&ProjectMeta> = state
        .projects
        .iter()
        .filter(|p| match state.projects_filter {
            ProjectsFilter::Mine => !p.trashed && !is_test_project(p),
            ProjectsFilter::Tests => !p.trashed && is_test_project(p),
            ProjectsFilter::Trash => p.trashed,
        })
        .filter(|p| found(&p.title) || p.folder.as_deref().is_some_and(found))
        .collect();
    open_one_first(&mut listed, &state.project.id);
    listed
}

/// Whether there are projects of kino's own checks outside the trash.
pub(crate) fn has_test_projects(state: &AppState) -> bool {
    state
        .projects
        .iter()
        .any(|p| !p.trashed && is_test_project(p))
}

/// The day behind an "updated" label: "Today", "Yesterday", "3 days ago".
pub(crate) fn last_opened_day(label: &str) -> &str {
    let label = label.trim();
    let today = matches!(label, "" | "Just now")
        || [" min ago", " hour ago", " hours ago"]
            .iter()
            .any(|end| label.ends_with(end));
    if today { "Today" } else { label }
}

/// Projects made by kino's own checks, kept out of the Mine list.
fn is_test_project(p: &ProjectMeta) -> bool {
    let low = p.title.trim().to_ascii_lowercase();
    low == "verification"
        || low.ends_with(" verification")
        || low == "motion study"
        || low.contains("smoke")
        || low.contains("fixture")
}

/// The store lists the videos newest first; only the open one goes in front of them.
fn open_one_first(videos: &mut [&ProjectMeta], open_id: &str) {
    videos.sort_by_key(|p| p.trashed || p.id != open_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poster_memory_keeps_a_limited_number_of_videos() {
        for n in 0..POSTER_MEMORY_LIMIT + 10 {
            store_poster(&format!("video-{n}"), 1, None);
        }
        let kept = POSTERS.with(|m| m.borrow().entries.len());
        assert_eq!(kept, POSTER_MEMORY_LIMIT);
        // The oldest were forgotten, the newest are known.
        assert!(POSTERS.with(|m| !m.borrow().entries.contains_key("video-0")));
        assert!(POSTERS.with(|m| m.borrow().entries.contains_key("video-100")));
    }

    #[test]
    fn the_newest_stay_first_as_the_store_sends_them_after_the_open_one() {
        let video = |id: &str, rev: u64| ProjectMeta {
            id: id.to_string(),
            rev,
            updated_label: "2 weeks ago".to_string(),
            ..ProjectMeta::default()
        };
        let mut state = AppState::demo_empty_1s();
        // Changed on different days of the same week; many edits do not make a video newer.
        state.projects = vec![video("newest", 1), video("next", 9), video("open", 2)];
        state.project.id = "open".to_string();
        let ids = |videos: Vec<&ProjectMeta>| -> Vec<String> {
            videos.iter().map(|p| p.id.clone()).collect()
        };
        assert_eq!(ids(listed_videos(&state)), ["open", "newest", "next"]);
        assert_eq!(ids(newest_videos(&state, 2)), ["open", "newest"]);
    }

    #[test]
    fn the_name_of_a_folder_finds_all_its_videos() {
        let video = |id: &str, folder: Option<&str>| ProjectMeta {
            id: id.to_string(),
            title: format!("Cut {id}"),
            folder: folder.map(str::to_string),
            ..ProjectMeta::default()
        };
        let mut state = AppState::demo_empty_1s();
        state.projects = vec![
            video("a", Some("Launch videos")),
            video("b", None),
            video("c", Some("Launch videos")),
        ];
        state.projects_query = "launch".to_string();
        let ids: Vec<&str> = listed_videos(&state)
            .iter()
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(ids, ["a", "c"]);
    }
}
