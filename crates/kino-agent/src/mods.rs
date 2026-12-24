//! Mods: the extras kino can add to itself. Each one is a model that runs on this computer
//! (`local_models`). The app (Settings > Mods) and agents (`project {action:"mods"}`) read this one
//! list. Kino also fetches one by itself when a call needs it, except one that a person removed:
//! that one stays away until somebody installs it again.

use serde_json::{Value, json};

use crate::AgentService;
use crate::local_models::{self, LocalModel, PICTURES};
use crate::types::{AgentError, ServiceConfig, ToolResponse};

/// Every mod, in the order people see them.
pub(crate) const MODELS: [&LocalModel; 7] = [
    &crate::cutout_drawn::FIGURES,
    &crate::cutout_follow::FOLLOWER,
    &crate::clean_background::PAINTER,
    &crate::depth_op::DEPTH,
    &PICTURES,
    &crate::sound_heard::EAR,
    &crate::song_parts::SONG_PARTS,
];

/// A mod and where it is now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mod {
    /// Its name in a call.
    pub key: &'static str,
    pub title: &'static str,
    /// What kino can do with it, in one short sentence.
    pub does: &'static str,
    /// Its size: what is still to fetch comes to this.
    pub mb: u64,
    pub state: ModState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModState {
    /// Not on this computer.
    Out,
    /// On its way: how many percent of it are here.
    Installing(u8),
    Installed,
    /// The last try did not work: why.
    Failed(String),
}

impl Mod {
    fn of(model: &LocalModel, config: &ServiceConfig) -> Self {
        let data_dir = &config.data_dir;
        let (bytes, got) = local_models::progress(model, data_dir);
        let state = if local_models::here(model, data_dir) {
            ModState::Installed
        } else if local_models::coming(model) {
            // The last file still has to be checked: only `Installed` is all of it.
            ModState::Installing((got * 100 / bytes.max(1)).min(99) as u8)
        } else {
            local_models::failed_lately(model).map_or(ModState::Out, |why| {
                ModState::Failed(local_models::sentence(&why))
            })
        };
        Self {
            key: model.key,
            title: model.title,
            does: model.does,
            mb: bytes.div_ceil(1_000_000),
            state,
        }
    }
}

/// The mods this computer can run.
pub fn list(config: &ServiceConfig) -> Vec<Mod> {
    (MODELS.iter())
        .filter(|model| local_models::runs_here(model, &config.data_dir))
        .map(|model| Mod::of(model, config))
        .collect()
}

fn named(key: &str, config: &ServiceConfig) -> Result<&'static LocalModel, AgentError> {
    let key = key.trim().to_ascii_lowercase();
    let fits = |model: &&LocalModel| local_models::runs_here(model, &config.data_dir);
    let mut models = MODELS.into_iter().filter(fits);
    (models.find(|model| model.key == key)).ok_or_else(|| {
        let keys: Vec<&str> = list(config).iter().map(|one| one.key).collect();
        AgentError::InvalidInput(format!(
            "There is no mod \"{key}\" here. The mods are: {}.",
            keys.join(", ")
        ))
    })
}

/// Starts to install a mod; the work goes on when the answer is dropped. `list` says how far it is.
pub fn install(
    key: &str,
    config: &ServiceConfig,
) -> Result<tokio::task::JoinHandle<()>, AgentError> {
    named(key, config).map(|model| local_models::install(model, config))
}

/// Takes a mod off this computer.
pub fn remove(key: &str, config: &ServiceConfig) -> Result<(), AgentError> {
    let model = named(key, config)?;
    if local_models::coming(model) {
        return Err(AgentError::InvalidInput(format!(
            "{} is still being installed: remove it once it is done.",
            model.title
        )));
    }
    local_models::remove(model, &config.data_dir)
        .map_err(|e| AgentError::Internal(format!("{} could not be removed: {e}", model.title)))
}

/// `project {action:"mods"}`: the list, after `install` or `remove`.
pub(crate) async fn action(svc: &AgentService, input: &Value) -> Result<ToolResponse, AgentError> {
    let config = svc.config();
    let asked = |field: &str| input.get(field).and_then(Value::as_str);
    if let Some(key) = asked("remove") {
        remove(key, config)?;
    }
    if let Some(key) = asked("install") {
        let work = install(key, config)?;
        // An open kino goes on with it beside the answer.
        let wait = crate::background::patience(local_models::WAIT);
        let _ = tokio::time::timeout(wait, work).await;
    }
    let mods = list(config);
    let mut lines = vec!["Mods add abilities to kino, and run on this computer:".to_string()];
    lines.extend(mods.iter().map(line));
    lines.push(
        "project {action:\"mods\", install:\"<name>\"} adds one, remove:\"<name>\" takes it off."
            .into(),
    );
    let told: Vec<Value> = mods.iter().map(told).collect();
    Ok(ToolResponse::ok(json!({ "mods": told }), lines.join("\n")))
}

fn line(one: &Mod) -> String {
    let state = match &one.state {
        ModState::Out => "not installed".to_string(),
        ModState::Installing(percent) => format!("installing, {percent}%"),
        ModState::Installed => "installed".to_string(),
        ModState::Failed(why) => format!("not installed. {why}"),
    };
    format!(
        "- {} ({}, {} MB): {state}. {}",
        one.key, one.title, one.mb, one.does
    )
}

fn told(one: &Mod) -> Value {
    let (state, percent, why) = match &one.state {
        ModState::Out => ("out", None, None),
        ModState::Installing(percent) => ("installing", Some(*percent), None),
        ModState::Installed => ("installed", None, None),
        ModState::Failed(why) => ("failed", None, Some(why)),
    };
    json!({
        "name": one.key, "title": one.title, "mb": one.mb,
        "state": state, "percent": percent, "why": why,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempWorkspace;
    use crate::{CallerContext, ToolVerb};
    use std::path::Path;

    fn state(key: &str, config: &ServiceConfig) -> ModState {
        let mods = list(config);
        (mods.into_iter().find(|one| one.key == key).expect("a mod")).state
    }

    fn put(folder: &Path, file: &str, bytes: u64) {
        std::fs::create_dir_all(folder).expect("folder");
        let made = std::fs::File::create(folder.join(file)).expect("file");
        made.set_len(bytes).expect("size");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_removed_mod_stays_away_until_it_is_installed_again() {
        let place = TempWorkspace::new("mods");
        let svc = place.service();
        let (dir, config) = (place.dir.clone(), svc.config().clone());
        let agent = async |input: Value| {
            let caller = CallerContext::for_channel("test");
            svc.call(ToolVerb::Project, input, caller).await
        };
        let depth = &crate::depth_op::DEPTH;
        let home = depth.home(&dir);
        assert_eq!(state("depth", &config), ModState::Out);

        // Half of its largest file is here while it comes.
        let (weights, spec) = depth.files[0];
        put(
            &home.join(weights),
            &format!("{}.1.ab.part", spec.file),
            spec.bytes / 2,
        );
        let coming = local_models::Coming::new(depth);
        assert_eq!(state("depth", &config), ModState::Installing(49));
        assert!(remove("depth", &config).is_err(), "not while it comes");
        drop(coming);

        for (at, spec) in depth.files {
            put(&home.join(at), spec.file, 1);
        }
        put(&home, "mine.onnx", 1);
        put(&home.join("DepthAnythingV2SmallF16.mlmodelc"), "made", 1);
        assert_eq!(state("depth", &config), ModState::Installed);

        let left = agent(json!({ "action": "mods", "remove": "depth" })).await;
        let left = left.expect("removed").text;
        assert!(
            left.contains("- depth (Depth, 50 MB): not installed."),
            "{left}"
        );
        assert_eq!(state("depth", &config), ModState::Out);
        let mut left: Vec<_> = (std::fs::read_dir(&home).expect("folder").flatten())
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .collect();
        left.sort();
        assert_eq!(left, ["mine.onnx", "removed"], "a person's own file stays");
        let Err(why) = local_models::ready(depth, &config).await else {
            panic!("it does not come back by itself");
        };
        assert!(why.words("").contains("Settings > Mods"));

        // A test never fetches: the reason is told instead.
        let asked = agent(json!({ "action": "mods", "install": "Depth" })).await;
        let told = asked.expect("known").text;
        assert!(told.contains("web access is off"), "{told}");
        assert!(matches!(state("depth", &config), ModState::Failed(_)));
        assert!(install("shoes", &config).is_err());
    }
}
