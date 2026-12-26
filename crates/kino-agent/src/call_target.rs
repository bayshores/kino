//! Which project and which scene a call means. Every tool asks here, so that the same words mean
//! the same project and the same scene everywhere.

use kino_schema::{Document, Scene};
use kino_store::{AgentCodes, AgentState};
use serde_json::Value;

use crate::AgentService;
use crate::refs::{RefKind, RefResolver, is_uuid_like};
use crate::types::{AgentError, CallerContext, ToolVerb};

/// The first of these fields that has words in it.
fn words<'a>(input: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .filter_map(|key| input.get(*key)?.as_str())
        .map(str::trim)
        .find(|text| !text.is_empty())
}

/// The project a call means: the one it names (`project`), else the caller's own, else the open
/// one.
pub(crate) fn call_project(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Option<String> {
    words(input, &["project", "projectId"])
        .map(str::to_string)
        .or_else(|| caller.project_id.clone())
        .or_else(|| svc.current_project().read())
}

/// [`call_project`], for a call that cannot go on without one.
pub(crate) fn need_project(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<String, AgentError> {
    call_project(svc, input, caller).ok_or_else(|| no_project("project"))
}

fn id_names_project(action: &str, input: &Value) -> bool {
    match action {
        "new" | "create" | "settings" | "record" => false,
        "import" => !crate::project::imports_a_project(input),
        _ => true,
    }
}

/// The project a call of the `project` tool means. That tool names it with `id`, except where
/// `id` is the name of a project to be made or is not read.
pub(crate) fn project_tool_project(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Option<String> {
    let action = words(input, &["action"]).unwrap_or("list");
    let id_names_it = id_names_project(&action.to_ascii_lowercase(), input);
    words(input, &["id"])
        .filter(|_| id_names_it)
        .map(str::to_string)
        .or_else(|| call_project(svc, input, caller))
}

/// The project a call of any tool means.
pub(crate) fn project_of_call(
    svc: &AgentService,
    verb: ToolVerb,
    input: &Value,
    caller: &CallerContext,
) -> Option<String> {
    match verb {
        ToolVerb::Project => project_tool_project(svc, input, caller),
        _ => call_project(svc, input, caller),
    }
}

/// [`project_tool_project`], for an action that cannot go on without one.
pub(crate) fn need_project_tool_project(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<String, AgentError> {
    project_tool_project(svc, input, caller).ok_or_else(|| no_project("id"))
}

/// The call with each project it names by its name (`project:"Launch film"`) named by its id, so
/// that a stop, a lock and the tool itself all read the same project. A name that no project has,
/// or that two have, is refused: never answered with the open project.
pub(crate) async fn with_project_ids(
    svc: &AgentService,
    verb: ToolVerb,
    mut input: Value,
) -> Result<Value, AgentError> {
    let action = words(&input, &["action"]).unwrap_or("list");
    let action = action.to_ascii_lowercase();
    let of_project = verb == ToolVerb::Project;
    let id_field = of_project && id_names_project(&action, &input);
    // `open` has nothing to rename: a name there says which one.
    let opens_by_name =
        of_project && action == "open" && words(&input, &["id", "project", "projectId"]).is_none();
    let fields = [
        ("project", "project", true),
        ("projectId", "projectId", true),
        // `manage` gives its id to other things too: it says itself what it did not find.
        ("id", "id", id_field && action != "manage"),
        ("name", "id", opens_by_name),
    ];
    for (field, put, must_exist) in fields {
        let read = match field {
            "id" => id_field,
            "name" => opens_by_name,
            _ => true,
        };
        let Some(said) = words(&input, &[field]).filter(|_| read) else {
            continue;
        };
        if is_uuid_like(said) {
            continue;
        }
        let said = said.to_string();
        let meant = svc.store().projects_meant(&said).await?;
        match meant.as_slice() {
            [id] => input[put] = Value::String(id.clone()),
            // An id that is not there is answered by the tool, as it always was.
            [] if !must_exist || (field != "name" && could_be_id(&said)) => {}
            [] => {
                return Err(AgentError::NotFound(format!(
                    "No project is named \"{said}\". project {{\"action\":\"list\"}} shows them all."
                )));
            }
            several => {
                return Err(AgentError::InvalidInput(format!(
                    "{} projects are named \"{said}\". Say which by its id: {}.",
                    several.len(),
                    several.join(", ")
                )));
            }
        }
    }
    Ok(input)
}

fn could_be_id(said: &str) -> bool {
    (said.chars()).all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn no_project(field: &str) -> AgentError {
    AgentError::NotFound(format!(
        "No open project. Pass {field}=\"<id>\" or open one first."
    ))
}

/// The scene a call names (`scene`: a name, a short code such as s1, or an id), else `unnamed`:
/// the scene this tool takes when the call names none.
pub(crate) fn call_scene<'a>(
    doc: &'a Document,
    codes: &AgentCodes,
    input: &Value,
    unnamed: Option<&'a Scene>,
) -> Result<&'a Scene, AgentError> {
    let Some(asked) = words(input, &["scene", "sceneId"]) else {
        return unnamed.ok_or_else(|| AgentError::NotFound("Project has no scenes.".to_string()));
    };
    let id = RefResolver::new(doc, codes)
        .resolve(asked, RefKind::Scene)
        .map_err(|missing| AgentError::NotFound(missing.message))?;
    let found = doc.scenes.iter().find(|scene| scene.id == id);
    found.ok_or_else(|| AgentError::NotFound(format!("Scene \"{asked}\" not found.")))
}

/// The scene the agent works on: the one its last edit changed, else the one an edit without a
/// scene goes to.
pub(crate) fn worked_on_scene<'a>(doc: &'a Document, state: &AgentState) -> Option<&'a Scene> {
    let focus = state.extra.get("focus").and_then(Value::as_str);
    doc.scenes
        .iter()
        .find(|scene| Some(scene.id.as_str()) == focus)
        .or_else(|| crate::scene_ops::default_scene(doc))
}

#[cfg(test)]
mod tests {
    use kino_schema::{create_document, create_scene};
    use serde_json::{Value, json};

    use crate::types::{AgentError, CallerContext, ServiceConfig, ToolVerb};
    use crate::{AgentService, stops};

    struct Workspace {
        dir: std::path::PathBuf,
        svc: AgentService,
    }

    impl Workspace {
        fn new(tag: &str) -> Self {
            let name = format!("kino-call-target-{tag}-{}", uuid::Uuid::new_v4());
            let dir = std::env::temp_dir().join(name);
            let mut config = ServiceConfig::new(&dir);
            config.no_outside = true;
            let svc = AgentService::open(config).expect("service");
            Self { dir, svc }
        }

        async fn call(&self, verb: ToolVerb, input: Value) -> Result<String, AgentError> {
            let caller = CallerContext::for_channel("test");
            let answer = self.svc.call(verb, input, caller).await?;
            Ok(answer.text)
        }

        /// A new project with two scenes, "Opening" and "Closing", which is now the open one.
        async fn project(&self, name: &str) -> String {
            let mut doc = create_document();
            doc.name = name.into();
            doc.scenes[0].name = "Opening".into();
            let mut closing = create_scene();
            closing.name = "Closing".into();
            doc.scenes.push(closing);
            let made = self.svc.store().create_project(doc, None).await.unwrap();
            let id = made.document.id.clone();
            self.svc.current_project().set(Some(id.clone())).unwrap();
            id
        }
    }

    impl Drop for Workspace {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[tokio::test]
    async fn a_stop_guards_the_project_that_the_project_tool_names() {
        let ws = Workspace::new("gate");
        let stopped = ws.project("Stopped").await;
        let edit = json!({ "project": stopped, "ops": [{ "op": "add_rect", "name": "Card" }] });
        ws.call(ToolVerb::Edit, edit).await.expect("edit");
        let mut settings = ws.svc.dashboard_state().settings();
        settings.limits.skip_board_under = 0;
        let saved = ws.svc.dashboard_state().replace_settings(settings).await;
        saved.expect("settings");
        let stored = ws.svc.store().get_project_readonly(&stopped).await;
        let rev = stored.unwrap().expect("project").revision;
        let ask = ws.svc.agent_state().update(&stopped, |draft| {
            stops::ask_stop(draft, stops::StopKind::Board, "Approve?", rev, None)
        });
        ask.await.expect("ask");
        let free = ws.project("Free").await;

        // "Free" is open: its id is in no field, and the call names the stopped project.
        let rename = |id: &str| json!({ "action": "rename", "id": id, "name": "New name" });
        let refused = ws.call(ToolVerb::Project, rename(&stopped)).await;
        assert!(
            matches!(refused, Err(AgentError::Stopped(_))),
            "{refused:?}"
        );

        // The other way around, and an id that names a project to be made, are not stopped or
        // are guarded by the open project.
        ws.svc.current_project().set(Some(stopped)).unwrap();
        ws.call(ToolVerb::Project, rename(&free))
            .await
            .expect("the free project has no stop");
        let new = json!({ "action": "create", "id": "fresh", "name": "Fresh" });
        let refused = ws.call(ToolVerb::Project, new).await;
        assert!(
            matches!(refused, Err(AgentError::Stopped(_))),
            "{refused:?}"
        );
    }

    #[tokio::test]
    async fn every_tool_says_the_same_when_no_project_is_open() {
        let ws = Workspace::new("none");
        let calls = [
            (ToolVerb::Look, json!({})),
            (ToolVerb::Inspect, json!({})),
            (ToolVerb::Check, json!({})),
            (ToolVerb::Render, json!({})),
            (ToolVerb::History, json!({})),
            (ToolVerb::Notes, json!({})),
            (
                ToolVerb::Library,
                json!({ "topic": "sfx", "actions": true }),
            ),
            (ToolVerb::Edit, json!({ "ops": [{ "op": "add_rect" }] })),
            (ToolVerb::Project, json!({ "action": "export" })),
        ];
        for (verb, input) in calls {
            let refused = ws.call(verb, input).await;
            assert!(
                matches!(&refused, Err(AgentError::NotFound(why)) if why.starts_with("No open project. Pass ")),
                "{verb:?}: {refused:?}"
            );
        }
    }

    #[tokio::test]
    async fn library_templates_reads_the_project_the_call_names() {
        let ws = Workspace::new("templates");
        let mut doc = create_document();
        doc.scenes[0].template = Some(kino_schema::SceneTemplate {
            length: 5.0,
            intro: 1.0,
            outro: 1.0,
            fields: Vec::new(),
        });
        let made = ws.svc.store().create_project(doc, None).await.unwrap();
        ws.project("Open and without a template").await;
        let input = json!({ "topic": "templates", "project": made.document.id });
        let answer = ws.call(ToolVerb::Library, input).await.expect("templates");
        assert!(answer.contains(" 1 project scene template"), "{answer}");
    }

    #[tokio::test]
    async fn inspect_shows_the_one_scene_its_target_names() {
        let ws = Workspace::new("inspect-target");
        ws.project("Two scenes").await;
        for input in [
            json!({ "targets": ["s2"] }),
            json!({ "target": "Closing" }),
            json!({ "targets": ["closing"] }),
        ] {
            let answer = ws.call(ToolVerb::Inspect, input.clone()).await;
            let answer = answer.expect("inspect");
            assert!(
                answer.starts_with("inspect s2 'Closing' "),
                "{input}: {answer}"
            );
        }
    }

    #[tokio::test]
    async fn every_tool_reads_a_scene_by_its_code_and_refuses_an_unknown_one() {
        let ws = Workspace::new("scene");
        ws.project("Two scenes").await;
        // The unknown format is refused after the scene is found: nothing renders.
        let calls = [
            (ToolVerb::Render, json!({ "format": "no-such-format" })),
            (
                ToolVerb::Library,
                json!({ "topic": "sfx", "actions": true }),
            ),
            (ToolVerb::Inspect, json!({})),
            (ToolVerb::Status, json!({})),
            (ToolVerb::Check, json!({ "pixels": false, "listen": false })),
            (ToolVerb::Look, json!({ "mode": "bounds" })),
        ];
        for (verb, mut input) in calls {
            for (scene, known) in [("s2", true), ("closing", true), ("Clsing", false)] {
                input["scene"] = json!(scene);
                let answer = ws.call(verb, input.clone()).await;
                let missing =
                    matches!(&answer, Err(AgentError::NotFound(why)) if why.contains("Clsing"));
                assert_eq!(missing, !known, "{verb:?} {scene}: {answer:?}");
                assert!(
                    !matches!(&answer, Err(AgentError::NotFound(_))) || !known,
                    "{verb:?} {scene}: {answer:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn a_project_that_does_not_read_is_named_with_the_reason_and_locks_no_other() {
        let ws = Workspace::new("unread");
        let good = ws.project("Good film").await;
        let bad = ws.project("Bad film").await;
        let file = ws.svc.store().store_path().to_path_buf();
        let mut stored: Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        for project in stored["projects"].as_array_mut().unwrap() {
            if project["document"]["id"] == json!(bad) {
                project["document"]["scenes"] = json!("gone");
            }
        }
        std::fs::write(&file, stored.to_string()).unwrap();

        // The bad one is still the open one here.
        for (verb, input) in [
            (ToolVerb::Status, json!({})),
            (ToolVerb::Project, json!({ "action": "list" })),
        ] {
            let list = ws.call(verb, input).await.expect("a list");
            assert!(list.contains(&good), "{list}");
            assert!(list.contains("(Bad film) does not read: "), "{list}");
        }
        for said in [bad.as_str(), "bad film"] {
            let refused = ws.call(ToolVerb::Status, json!({ "project": said })).await;
            let why = refused.expect_err("does not read").to_string();
            assert!(why.contains("\"Bad film\" does not read"), "{why}");
        }
        let opened = ws.call(ToolVerb::Status, json!({ "project": "Good film" }));
        assert!(opened.await.is_ok());
    }

    #[tokio::test]
    async fn a_project_can_be_named_by_its_name_and_never_answers_with_another() {
        let ws = Workspace::new("by-name");
        let film = ws.project("Launch film").await;
        let twins = [ws.project("Twin").await, ws.project("twin").await];
        let open = ws.project("Open one").await;
        for (verb, input) in [
            (ToolVerb::Status, json!({ "project": "launch film" })),
            (
                ToolVerb::Project,
                json!({ "action": "open", "id": "Launch film" }),
            ),
            (
                ToolVerb::Project,
                json!({ "action": "open", "name": "Launch film" }),
            ),
        ] {
            ws.svc.current_project().set(Some(open.clone())).unwrap();
            let answer = ws.call(verb, input.clone()).await.expect("found");
            assert!(answer.contains(&film), "{input}: {answer}");
        }
        for name in ["Nope", "No such film"] {
            let input = json!({ "action": "open", "name": name });
            let refused = ws.call(ToolVerb::Project, input).await;
            assert!(
                matches!(&refused, Err(AgentError::NotFound(why)) if why.contains(name)),
                "{refused:?}"
            );
        }
        let refused = ws
            .call(ToolVerb::Status, json!({ "project": "Twin" }))
            .await;
        assert!(
            matches!(&refused, Err(AgentError::InvalidInput(why)) if twins.iter().all(|id| why.contains(id))),
            "{refused:?}"
        );
        // A project to be made keeps its own name, whoever else has it.
        let new = json!({ "action": "create", "name": "Twin" });
        ws.call(ToolVerb::Project, new).await.expect("a third twin");
    }
}
