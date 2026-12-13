//! Background runtime host for the native macOS GPUI desktop app.
//!
//! Opens `AgentService`, hosts the local loopback `kino-server` (writing `runtime.json`
//! so `kino` CLI / MCP agents automatically discover the running desktop session), and
//! projects stored workspace projects into `kino_ui::AppState`.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use kino_agent::{AgentService, ServiceConfig};
use kino_platform::DisplayAccessibilityState;
use kino_schema::Document;
use kino_server::{RunningServer, ServerConfig, ServerOptions};
use kino_ui::{
    AppScreen, AppState, LayerKind, ProjectMeta, StageMode, ThemeMode, TimelineLayer, VoiceState,
};

/// Live desktop session holding the in-process `AgentService`, background HTTP/SSE server,
/// and dedicated Tokio runtime thread.
pub struct DesktopRuntime {
    pub service: Arc<AgentService>,
    _server: Option<RunningServer>,
    _tokio_rt: tokio::runtime::Runtime,
}

impl DesktopRuntime {
    /// Opens `AgentService` for `data_dir` and binds the local loopback HTTP/SSE server.
    pub fn start(data_dir: PathBuf) -> Result<Self, String> {
        let service = Arc::new(
            AgentService::open(ServiceConfig::new(data_dir))
                .map_err(|err| format!("open kino workspace failed: {err}"))?,
        );

        let tokio_rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|err| format!("create desktop tokio runtime failed: {err}"))?;

        let server_cfg = ServerConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            token: None,
            cors_origin: None,
        };
        let server_opts = ServerOptions {
            write_runtime_json: true,
            ..ServerOptions::default()
        };

        let server = match tokio_rt.block_on(kino_server::spawn_server(
            Arc::clone(&service),
            server_cfg,
            server_opts,
        )) {
            Ok(running) => Some(running),
            Err(err) => {
                eprintln!("kino-app: local loopback server warning: {err}");
                None
            }
        };

        Ok(Self {
            service,
            _server: server,
            _tokio_rt: tokio_rt,
        })
    }

    /// Loads the current workspace state and optional active `Document` into `AppState`.
    pub fn build_initial_state(
        &self,
        a11y: DisplayAccessibilityState,
        theme_override: Option<ThemeMode>,
    ) -> (AppState, Option<Document>) {
        let mode = theme_override.unwrap_or(if a11y.is_dark_appearance {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        });

        let mut state = AppState::demo_empty_1s();
        state.settings.theme_mode = mode;
        state.settings.reduce_motion = a11y.reduce_motion;
        state.settings.reduce_transparency = a11y.reduce_transparency;
        state.settings.storage_path = self.service.config().data_dir.display().to_string();

        let projects = self
            ._tokio_rt
            .block_on(self.service.store().list_projects())
            .unwrap_or_default();

        let current_id = self
            .service
            .current_project()
            .read()
            .or_else(|| projects.first().map(|p| p.id.clone()));

        let mut active_doc: Option<Document> = None;
        if let Some(pid) = current_id
            && let Ok(Some(stored)) = self._tokio_rt.block_on(self.service.store().get_project(&pid))
        {
            let doc = stored.document;
            let meta = project_meta_from_document(&doc, stored.revision);
            state.layers = timeline_layers_from_document(&doc);
            state.project = meta;
            state.screen = AppScreen::YourVideo;
            state.stage_mode = StageMode::Live;
            state.drawer_open = true;
            state.voice = VoiceState {
                working: false,
                headline: "Ready when you are.".to_string(),
                can_undo: stored.revision > 1,
                inline_confirm_prompt: None,
                active_render: None,
            };
            active_doc = Some(doc);
        } else {
            state.screen = AppScreen::YourVideo;
            state.stage_mode = StageMode::NewVideo;
            state.drawer_open = false;
            state.timeline_open = false;
        }

        if !projects.is_empty() {
            state.projects = projects
                .into_iter()
                .map(|summary| ProjectMeta {
                    id: summary.id,
                    title: summary.name,
                    width: 1920,
                    height: 1080,
                    fps: 30,
                    duration_secs: 1.0,
                    rev: summary.revision,
                    updated_label: summary.updated_at,
                    aspect_label: "16:9 1080p".to_string(),
                    trashed: summary.trashed_at.is_some(),
                })
                .collect();
        } else {
            state.projects.clear();
        }

        (state, active_doc)
    }
}

fn project_meta_from_document(doc: &Document, rev: u64) -> ProjectMeta {
    let scene = doc.scenes.first();
    let width = scene.map(|s| s.width.round().max(1.0) as u32).unwrap_or(1920);
    let height = scene
        .map(|s| s.height.round().max(1.0) as u32)
        .unwrap_or(1080);
    let duration_secs = scene.map(|s| s.duration.max(0.5)).unwrap_or(1.0);
    let fps = doc.fps.map(|f| f.as_f64().round().max(1.0) as u32).unwrap_or(30);
    let aspect_label = if height > width {
        format!("9:16 {}p", width)
    } else if width == height {
        format!("1:1 {}p", height)
    } else {
        format!("16:9 {}p", height)
    };

    ProjectMeta {
        id: doc.id.clone(),
        title: if doc.name.trim().is_empty() {
            "Untitled video".to_string()
        } else {
            doc.name.clone()
        },
        width,
        height,
        fps,
        duration_secs,
        rev,
        updated_label: "Just now".to_string(),
        aspect_label,
        trashed: false,
    }
}

fn timeline_layers_from_document(doc: &Document) -> Vec<TimelineLayer> {
    let Some(scene) = doc.scenes.first() else {
        return Vec::new();
    };
    let scene_dur = scene.duration.max(0.5);
    scene
        .layers
        .iter()
        .enumerate()
        .map(|(idx, layer)| {
            let kind = match layer.layer_type {
                kino_schema::LayerType::Text => LayerKind::Text,
                kino_schema::LayerType::Video => LayerKind::Video,
                kino_schema::LayerType::Audio => LayerKind::Audio,
                kino_schema::LayerType::Script => {
                    if layer.src.ends_with(".riv") {
                        LayerKind::VectorRig
                    } else {
                        LayerKind::Scene3D
                    }
                }
                _ => LayerKind::Shape,
            };
            let start_secs = layer.media_start.max(0.0);
            let dur = if layer.media_duration > 0.0 {
                layer.media_duration
            } else {
                scene_dur
            };
            let end_secs = (start_secs + dur).clamp(start_secs + 0.1, scene_dur);
            TimelineLayer {
                id: layer.id.clone(),
                name: if layer.name.trim().is_empty() {
                    format!("Layer {}", idx + 1)
                } else {
                    layer.name.clone()
                },
                kind,
                start_secs,
                end_secs,
                selected: idx == 0,
                muted: !layer.visible,
                active_agent_index: None,
            }
        })
        .collect()
}
