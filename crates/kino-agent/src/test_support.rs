//! What the tests of several modules share: a data folder that goes away with the test, a sample
//! project and one edit call.

use std::path::PathBuf;

use kino_schema::create_document;
use serde_json::json;
use uuid::Uuid;

use crate::{AgentService, CallerContext, ServiceConfig, ToolResponse, ToolVerb};

pub(crate) struct TempWorkspace {
    pub(crate) dir: PathBuf,
}

impl TempWorkspace {
    pub(crate) fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "kino-agent-test-{tag}-{}",
            &Uuid::new_v4().to_string()[..8]
        ));
        std::fs::create_dir_all(&dir).expect("create temp workspace");
        Self { dir }
    }

    pub(crate) fn service(&self) -> AgentService {
        let mut cfg = ServiceConfig::new(&self.dir);
        cfg.no_outside = true;
        AgentService::open(cfg).expect("open AgentService")
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub(crate) async fn create_sample_project(svc: &AgentService, name: &str) -> String {
    let mut doc = create_document();
    doc.name = name.to_string();
    doc.scenes[0].width = 1280.0;
    doc.scenes[0].height = 720.0;
    doc.scenes[0].duration = 5.0;
    let created = svc
        .store()
        .create_project(doc, None)
        .await
        .expect("create project");
    svc.current_project()
        .set(Some(created.document.id.clone()))
        .expect("set current project");
    created.document.id
}

pub(crate) async fn edit_call(svc: &AgentService, input: serde_json::Value) -> ToolResponse {
    let caller = CallerContext::for_channel("test");
    svc.call(ToolVerb::Edit, input, caller)
        .await
        .expect("edit call")
}

/// Imports a picture from disk with no credit and puts it in the video: its media id.
pub(crate) async fn place_logo(ws: &TempWorkspace, svc: &AgentService, pid: &str) -> String {
    let file = ws.dir.join("logo.svg");
    let square = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><rect width="40" height="40" fill="#fff"/></svg>"##;
    std::fs::write(&file, square).expect("svg");
    let made = crate::media_import::import_for_project(svc, &file, None, Some(pid.to_string()))
        .await
        .expect("import");
    let place = json!({ "op": "add_layer", "layerType": "image", "name": "Logo", "properties":
        { "src": made.record.src, "x": 250, "y": 20, "width": 40, "height": 40 } });
    let placed = edit_call(svc, json!({ "project": pid, "ops": [place] })).await;
    assert!(placed.ok, "{}", placed.text);
    made.record.id
}
