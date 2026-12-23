//! What the person sets, and where it is saved.

use super::*;

/// Saves the theme, the background and the panel layout.
pub(super) async fn save_appearance(
    ctx: &mut CommandCtx<'_>,
    theme_mode: ThemeMode,
    stage_theme_id: String,
    dock_layout: DockLayout,
    scrim_pct: u8,
) {
    let mut next = ctx.service.dashboard_state().settings();
    next.appearance.pinned_stage_id = stage_theme_id.clone();
    next.appearance.dock_layout = dock_layout_to_schema(dock_layout);
    next.appearance.scrim_opacity = u64::from(scrim_pct.min(70));
    ctx.state.active_stage_theme_id = Some(stage_theme_id.clone());

    let save_dashboard = ctx.service.dashboard_state().replace_settings(next).await;
    let pref = match theme_mode {
        ThemeMode::Dark => ThemePreference::Dark,
        ThemeMode::Light => ThemePreference::Light,
    };
    let save_theme = write_persisted_ui_prefs(
        &ctx.service.config().data_dir,
        theme_mode,
        pref,
        Some(&stage_theme_id),
        None,
    );

    match (save_dashboard, save_theme) {
        (Ok(_), Ok(())) => {
            ctx.sync().await;
            ctx.say("Saved appearance settings.".to_string());
        }
        (Err(err), _) => {
            ctx.fail(format!("Could not save settings: {err}"));
        }
        (_, Err(err)) => {
            ctx.fail(err);
        }
    }
}

/// Remembers which What's new card was closed.
pub(super) fn mark_whats_new_seen(ctx: &mut CommandCtx<'_>, id: String) {
    if let Err(err) = save_whats_new_seen(&ctx.service.config().data_dir, &id) {
        ctx.fail(err);
    }
}

/// Keeps the panel sizes the person dragged.
pub(super) fn keep_panel_sizes(ctx: &mut CommandCtx<'_>, sizes: crate::state::PanelSizes) {
    if let Err(err) = save_panel_sizes(&ctx.service.config().data_dir, &sizes) {
        ctx.fail(err);
    }
}

/// Keeps what the person did in the permissions card.
pub(super) fn keep_permissions_prefs(ctx: &mut CommandCtx<'_>, perms: PermissionsPrefs) {
    if let Err(err) = save_permissions_prefs(&ctx.service.config().data_dir, &perms) {
        ctx.fail(err);
    }
}

/// Sends the kept model lists, and asks the apps whose list is old beside the bridge.
pub(super) async fn refresh_agent_models(ctx: &mut CommandCtx<'_>) {
    let path = ModelCache::path_in(&ctx.service.config().data_dir);
    let mut cache = ModelCache::load(&path);
    ctx.tell(LiveEvent::AgentModels(model_lists(&cache)));
    if ctx.service.config().no_outside || kino_platform::is_outside_blocked() {
        return;
    }
    let now = now_secs();
    // The login shell's wide PATH, so a Finder-opened app still finds the agent apps.
    let agent_env = ctx.service.ready_probe().effective_env().await;
    let stale: Vec<(ProviderKind, PathBuf, BinaryKey)> = ProviderKind::ALL
        .iter()
        .filter_map(|&kind| {
            let program = find_provider_binary(kind, &agent_env)?;
            let key = BinaryKey::of(&program)?;
            cache
                .needs_refresh(kind, &key, now)
                .then_some((kind, program, key))
        })
        .collect();
    let asking = Arc::clone(&ctx.state.asking_models);
    if stale.is_empty() || asking.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    // An empty private folder, so no app picks up a project's own settings or hooks.
    let cwd = ctx
        .service
        .config()
        .data_dir
        .join("agent")
        .join("models-ask");
    // The same wide PATH the agent runs with, so node-based apps start from Finder too.
    let path_env: BTreeMap<String, String> = agent_env
        .get("PATH")
        .map(|p| BTreeMap::from([("PATH".to_string(), p.clone())]))
        .unwrap_or_default();
    let queue = Arc::clone(ctx.queue);
    let notify = ctx.notify.clone();
    ctx.rt.spawn(async move {
        // One app at a time, each at low priority (`ask_models`).
        for (kind, program, key) in stale {
            let models = match ask_models(kind, &program, &cwd, &path_env).await {
                Ok(models) => models,
                // A failed ask keeps the last list and is tried again the next day.
                Err(_) => cache.list(kind),
            };
            cache.put(kind, key, now_secs(), models);
        }
        let _ = cache.save(&path);
        asking.store(false, std::sync::atomic::Ordering::SeqCst);
        push_event(&queue, &notify, LiveEvent::AgentModels(model_lists(&cache)));
    });
}

/// Saves every setting the window shows.
pub(super) async fn save(ctx: &mut CommandCtx<'_>, settings: Box<SettingsState>, rev: u64) {
    ctx.state.settings_rev = rev;
    let mut next = ctx.service.dashboard_state().settings();
    apply_ui_settings_to_schema(&settings, &mut next);
    ctx.state.active_stage_theme_id = Some(settings.stage_theme_id.clone());
    let save_dashboard = ctx.service.dashboard_state().replace_settings(next).await;
    let save_theme = write_persisted_ui_prefs(
        &ctx.service.config().data_dir,
        settings.theme_mode,
        settings.theme_preference,
        Some(&settings.stage_theme_id),
        Some(settings.auto_check_updates),
    );
    if let Some(updater) = &ctx.state.updater {
        updater.set_auto_check(settings.auto_check_updates);
    }
    match (save_dashboard, save_theme) {
        // No toast on success: the changed setting on screen is the confirmation.
        (Ok(_), Ok(())) => {
            ctx.sync().await;
        }
        (Err(err), _) => {
            // The window goes back to the settings that are saved.
            ctx.sync().await;
            ctx.fail(format!("Could not save settings: {err}"));
        }
        (_, Err(err)) => {
            ctx.fail(err);
        }
    }
}

pub(super) fn build_synced_settings(
    dash: &kino_schema::DashboardSettings,
    data_dir: &Path,
    storage: &CachedStorageSnapshot,
    active_stage_theme_id: &str,
    persisted_theme_mode: Option<ThemeMode>,
    persisted_theme_preference: Option<ThemePreference>,
    share_links: &[ShareLinkItem],
) -> SettingsState {
    let mut s = SettingsState::default();
    if let Some(m) = persisted_theme_mode {
        s.theme_mode = m;
    }
    if let Some(p) = persisted_theme_preference {
        s.theme_preference = p;
    }
    s.app_icon = dash.appearance.app_icon;
    s.stage_theme_id = active_stage_theme_id.to_string();
    s.pinned_stage_id = dash.appearance.pinned_stage_id.clone();
    s.dock_layout = dock_layout_from_schema(dash.appearance.dock_layout);
    s.scrim_pct = dash.appearance.scrim_opacity.min(70) as u8;
    s.stage_mode = match dash.appearance.stage_mode {
        SchemaStageMode::Rotate => StageBackgroundMode::Rotate,
        SchemaStageMode::Pinned => StageBackgroundMode::Pinned,
        SchemaStageMode::Plain => StageBackgroundMode::Plain,
    };
    s.stage_motion = match dash.appearance.stage_motion {
        SchemaStageMotion::Ambient => StageMotionMode::Ambient,
        SchemaStageMotion::Still => StageMotionMode::Still,
    };
    s.easter_eggs = dash.appearance.easter_eggs;
    s.unlocked_stages = dash.appearance.unlocked_stages.clone();
    s.disabled_stages = dash.appearance.disabled_stages.clone();
    s.installed_stage_packs = storage.installed_stage_packs.clone();

    s.selected_agent_app = ProviderKind::parse(&dash.agents.app)
        .map(|p| p.label().to_string())
        .unwrap_or_else(|| "Claude Code".to_string());
    s.agent_tools_read = dash.agents.tools == AgentTools::Read;
    s.agent_models = dash.agents.models.clone();
    s.agent_efforts = dash.agents.efforts.clone();
    s.channels_enabled = dash.channels;
    s.web_media_search = dash.sounds.search;
    s.freesound_key = dash.sounds.freesound_key.clone().unwrap_or_default();

    let stop_enabled = |key: &str| {
        dash.approvals
            .get(key)
            .copied()
            .unwrap_or(ApprovalPolicy::Ask)
            == ApprovalPolicy::Ask
    };
    s.stop_on_storyboard = stop_enabled("checkpoint-board");
    s.stop_on_rough_cut = stop_enabled("checkpoint-rough");
    s.stop_on_color = stop_enabled("checkpoint-color");
    s.stop_on_sound = stop_enabled("checkpoint-sound");
    s.skip_board_under = dash.limits.skip_board_under as u32;
    s.skip_rough_under = dash.limits.skip_rough_under as u32;
    s.skip_color_under = dash.limits.skip_color_under as u32;
    s.skip_sound_under = dash.limits.skip_sound_under as u32;

    let pol_str = |key: &str| -> String {
        match dash
            .approvals
            .get(key)
            .copied()
            .unwrap_or(ApprovalPolicy::Ask)
        {
            ApprovalPolicy::Allow => "allow",
            ApprovalPolicy::Deny => "deny",
            ApprovalPolicy::Ask => "ask",
        }
        .to_string()
    };
    s.approval_final_render = pol_str("final-render");
    s.approval_large_import = pol_str("large-import");
    s.approval_delete_scene = pol_str("delete-scene");
    s.approval_delete_project = pol_str("delete-project");
    s.approval_overwrite_export = pol_str("overwrite-export");
    s.approval_share_link = pol_str("share-link");
    s.approval_crew_budget = pol_str("crew-budget");
    s.approval_film_site = pol_str("film-site");
    s.approval_film_app = pol_str("film-app");
    s.approval_film_risky = pol_str("film-risky");
    s.limit_final_render_frames = dash.limits.final_render_frames as u32;
    s.limit_import_mb = dash.limits.import_megabytes as u32;

    s.export_format = match dash.exports.format {
        ExportFormat::Mp4 => "mp4",
        ExportFormat::Webm => "webm",
        ExportFormat::Mov => "mov",
        ExportFormat::Gif => "gif",
    }
    .to_string();
    s.export_aspect = dash.exports.aspect.clone();
    s.export_resolution = dash.exports.resolution.clone();
    s.export_fps = dash.exports.fps.as_f64().round().max(1.0) as u32;
    s.export_folder = dash.exports.folder.clone();
    s.export_quality = match dash.exports.video_quality {
        VideoQuality::Small => "small",
        VideoQuality::Standard => "standard",
        VideoQuality::High => "high",
    }
    .to_string();
    s.export_encoder = match dash.exports.video_encoder {
        VideoEncoder::Auto => "auto".to_string(),
        VideoEncoder::Videotoolbox => "videotoolbox".to_string(),
        VideoEncoder::Software => "software".to_string(),
        other => format!("{other:?}").to_ascii_lowercase(),
    };
    s.export_preset = format!(
        "{} {} ({})",
        match dash.exports.video_quality {
            VideoQuality::High => "Final",
            VideoQuality::Small => "Compact",
            VideoQuality::Standard => "Standard",
        },
        s.export_format.to_ascii_uppercase(),
        s.export_resolution
    );

    s.render_gpu = dash.compute.graphics.clone();
    s.render_frames_at_once = match dash.compute.frames_at_once {
        FramesAtOnce::Auto(_) => 0,
        FramesAtOnce::Count(n) => n as u8,
    };
    s.render_free_mem_pct = dash.compute.keep_free_percent as u8;
    s.max_helper_agents = dash.compute.max_helper_agents.clamp(1, 6);
    s.render_draft_size = dash.compute.draft_width as u16;
    s.preview_cache_enabled = dash.compute.preview_cache;
    s.frame_cache_mb = dash.compute.frame_cache_megabytes as u32;
    s.render_cache_mb = dash.compute.render_cache_megabytes as u32;
    s.preview_cache_mb = dash.compute.preview_cache_megabytes as u32;
    s.ffmpeg_ok = storage.ffmpeg_ok;
    s.ffprobe_ok = storage.ffprobe_ok;
    s.gifski_ok = storage.gifski_ok;

    s.notify_quiet = dash.notify.quiet;
    s.notify_needs_you = dash.notify.needs_you;
    s.trackpad_taps = dash.notify.taps;
    kino_platform::set_taps_wanted(s.trackpad_taps);

    s.storage_path = data_dir.display().to_string();
    s.storage_used_label = format_bytes(storage.storage_bytes);
    s.preview_cache_used_bytes = storage.preview_cache_used_bytes;
    s.frame_cache_used_bytes = storage.frame_cache_used_bytes;
    s.render_cache_used_bytes = storage.render_cache_used_bytes;
    s.share_links = share_links.to_vec();
    s
}

pub(super) fn apply_ui_settings_to_schema(
    ui: &SettingsState,
    dst: &mut kino_schema::DashboardSettings,
) {
    dst.appearance.app_icon = ui.app_icon;
    dst.appearance.pinned_stage_id = ui.pinned_stage_id.clone();
    dst.appearance.dock_layout = dock_layout_to_schema(ui.dock_layout);
    dst.appearance.scrim_opacity = u64::from(ui.scrim_pct.min(70));
    dst.appearance.stage_mode = match ui.stage_mode {
        StageBackgroundMode::Rotate => SchemaStageMode::Rotate,
        StageBackgroundMode::Pinned => SchemaStageMode::Pinned,
        StageBackgroundMode::Plain => SchemaStageMode::Plain,
    };
    dst.appearance.stage_motion = match ui.stage_motion {
        StageMotionMode::Ambient => SchemaStageMotion::Ambient,
        StageMotionMode::Still => SchemaStageMotion::Still,
    };
    dst.appearance.easter_eggs = ui.easter_eggs;
    dst.appearance.unlocked_stages = ui.unlocked_stages.clone();
    dst.appearance.disabled_stages = ui.disabled_stages.clone();

    dst.agents.app = match ui.selected_agent_app.to_ascii_lowercase().as_str() {
        s if s.contains("codex") => "codex".to_string(),
        s if s.contains("antigravity") || s.contains("agy") => "agy".to_string(),
        _ => "claude-code".to_string(),
    };
    dst.agents.tools = if ui.agent_tools_read {
        AgentTools::Read
    } else {
        AgentTools::Kino
    };
    dst.agents.models = ui.agent_models.clone();
    dst.agents.efforts = ui.agent_efforts.clone();
    dst.channels = ui.channels_enabled;

    let set_stop =
        |map: &mut std::collections::BTreeMap<String, ApprovalPolicy>, key: &str, on: bool| {
            map.insert(
                key.to_string(),
                if on {
                    ApprovalPolicy::Ask
                } else {
                    ApprovalPolicy::Allow
                },
            );
        };
    set_stop(
        &mut dst.approvals,
        "checkpoint-board",
        ui.stop_on_storyboard,
    );
    set_stop(&mut dst.approvals, "checkpoint-rough", ui.stop_on_rough_cut);
    set_stop(&mut dst.approvals, "checkpoint-color", ui.stop_on_color);
    set_stop(&mut dst.approvals, "checkpoint-sound", ui.stop_on_sound);

    let parse_pol = |raw: &str| match raw {
        "allow" => ApprovalPolicy::Allow,
        "deny" => ApprovalPolicy::Deny,
        _ => ApprovalPolicy::Ask,
    };
    dst.approvals.insert(
        "final-render".to_string(),
        parse_pol(&ui.approval_final_render),
    );
    dst.approvals.insert(
        "large-import".to_string(),
        parse_pol(&ui.approval_large_import),
    );
    dst.approvals.insert(
        "delete-scene".to_string(),
        parse_pol(&ui.approval_delete_scene),
    );
    dst.approvals.insert(
        "delete-project".to_string(),
        parse_pol(&ui.approval_delete_project),
    );
    dst.approvals.insert(
        "overwrite-export".to_string(),
        parse_pol(&ui.approval_overwrite_export),
    );
    dst.approvals
        .insert("share-link".to_string(), parse_pol(&ui.approval_share_link));
    dst.approvals.insert(
        "crew-budget".to_string(),
        parse_pol(&ui.approval_crew_budget),
    );
    for (kind, policy) in [
        ("film-site", &ui.approval_film_site),
        ("film-app", &ui.approval_film_app),
        ("film-risky", &ui.approval_film_risky),
    ] {
        dst.approvals.insert(kind.to_string(), parse_pol(policy));
    }

    dst.limits.skip_board_under = u64::from(ui.skip_board_under).min(3600);
    dst.limits.skip_rough_under = u64::from(ui.skip_rough_under).min(3600);
    dst.limits.skip_color_under = u64::from(ui.skip_color_under).min(3600);
    dst.limits.skip_sound_under = u64::from(ui.skip_sound_under).min(3600);
    dst.limits.final_render_frames = u64::from(ui.limit_final_render_frames.clamp(1, 100_000));
    dst.limits.import_megabytes = u64::from(ui.limit_import_mb.clamp(1, 100_000));

    dst.exports.format = match ui.export_format.as_str() {
        "webm" => ExportFormat::Webm,
        "mov" => ExportFormat::Mov,
        "gif" => ExportFormat::Gif,
        _ => ExportFormat::Mp4,
    };
    dst.exports.aspect = ui.export_aspect.clone();
    dst.exports.resolution = ui.export_resolution.clone();
    dst.exports.fps =
        FrameRate::from_f64(f64::from(ui.export_fps.max(1))).unwrap_or(FrameRate::FPS_30);
    dst.exports.folder = ui.export_folder.clone();
    dst.exports.video_quality = match ui.export_quality.to_ascii_lowercase().as_str() {
        "small" | "smaller" => VideoQuality::Small,
        "high" => VideoQuality::High,
        _ => VideoQuality::Standard,
    };
    dst.exports.video_encoder = match ui.export_encoder.to_ascii_lowercase().as_str() {
        "software" | "software (cpu)" => VideoEncoder::Software,
        "videotoolbox" | "apple" | "apple hardware" => VideoEncoder::Videotoolbox,
        _ => VideoEncoder::Auto,
    };

    dst.compute.graphics = ui.render_gpu.clone();
    dst.compute.frames_at_once = if ui.render_frames_at_once == 0 {
        FramesAtOnce::Auto(FramesAtOnceAuto::Auto)
    } else {
        FramesAtOnce::Count(u32::from(ui.render_frames_at_once.clamp(1, 8)))
    };
    dst.compute.keep_free_percent = u64::from(ui.render_free_mem_pct.clamp(5, 60));
    dst.compute.max_helper_agents = ui.max_helper_agents.clamp(1, 6);
    dst.compute.draft_width = u32::from(ui.render_draft_size);
    dst.compute.preview_cache = ui.preview_cache_enabled;
    dst.compute.frame_cache_megabytes = u64::from(ui.frame_cache_mb.clamp(64, 65536));
    dst.compute.render_cache_megabytes = u64::from(ui.render_cache_mb.clamp(64, 65536));
    dst.compute.preview_cache_megabytes = u64::from(ui.preview_cache_mb.clamp(64, 65536));

    dst.notify.quiet = ui.notify_quiet;
    dst.notify.needs_you = ui.notify_needs_you;
    dst.notify.taps = ui.trackpad_taps;
    dst.sounds.search = ui.web_media_search;
    if !ui.freesound_key.trim().is_empty() {
        dst.sounds.freesound_key = Some(ui.freesound_key.trim().to_string());
    }
}

fn dock_layout_to_schema(dock: DockLayout) -> DockLayoutId {
    match dock {
        DockLayout::TahoeGlass => DockLayoutId::TahoeGlass,
        DockLayout::SplitIslands => DockLayoutId::SplitIslands,
        DockLayout::TwoTierConsole => DockLayoutId::TwoTierConsole,
        DockLayout::SculptedCradle => DockLayoutId::SculptedCradle,
        DockLayout::WhisperRail => DockLayoutId::WhisperRail,
    }
}

/// The newest What's new day the person closed, if any.
pub fn read_whats_new_seen(data_dir: &Path) -> Option<String> {
    read_ui_prefs_file(data_dir)?
        .whats_new_seen
        .filter(|id| !id.trim().is_empty())
}

/// Keeps `id` as the newest What's new day the person has seen; the other preferences stay.
pub fn save_whats_new_seen(data_dir: &Path, id: &str) -> Result<(), String> {
    let path = data_dir.join("agent").join("ui-prefs.json");
    let mut prefs = read_ui_prefs_file(data_dir).unwrap_or_default();
    prefs.whats_new_seen = Some(id.to_string());
    let bytes = serde_json::to_vec(&prefs).map_err(|e| format!("encode ui-prefs failed: {e}"))?;
    write_atomic_fast(&path, &bytes, FILE_MODE)
        .map(|_| ())
        .map_err(|e| format!("save ui-prefs failed: {e}"))
}

/// Reads the user's saved editor panel sizes, if any.
pub fn read_panel_sizes(data_dir: &Path) -> crate::state::PanelSizes {
    read_ui_prefs_file(data_dir)
        .and_then(|prefs| prefs.panel_sizes)
        .unwrap_or_default()
}

/// Keeps `sizes` in `<data_dir>/agent/ui-prefs.json`; the other preferences stay.
pub fn save_panel_sizes(data_dir: &Path, sizes: &crate::state::PanelSizes) -> Result<(), String> {
    let path = data_dir.join("agent").join("ui-prefs.json");
    let mut prefs = read_ui_prefs_file(data_dir).unwrap_or_default();
    prefs.panel_sizes = Some(*sizes);
    let bytes = serde_json::to_vec(&prefs).map_err(|e| format!("encode ui-prefs failed: {e}"))?;
    write_atomic_fast(&path, &bytes, FILE_MODE)
        .map(|_| ())
        .map_err(|e| format!("save ui-prefs failed: {e}"))
}

/// Reads saved macOS permissions onboarding preferences, if any.
pub fn read_permissions_prefs(data_dir: &Path) -> PermissionsPrefs {
    read_ui_prefs_file(data_dir)
        .and_then(|prefs| prefs.permissions)
        .unwrap_or_default()
}

/// Keeps `perms` in `<data_dir>/agent/ui-prefs.json`; the other preferences stay.
pub fn save_permissions_prefs(data_dir: &Path, perms: &PermissionsPrefs) -> Result<(), String> {
    let path = data_dir.join("agent").join("ui-prefs.json");
    let mut prefs = read_ui_prefs_file(data_dir).unwrap_or_default();
    prefs.permissions = Some(perms.clone());
    let bytes = serde_json::to_vec(&prefs).map_err(|e| format!("encode ui-prefs failed: {e}"))?;
    write_atomic_fast(&path, &bytes, FILE_MODE)
        .map(|_| ())
        .map_err(|e| format!("save ui-prefs failed: {e}"))
}

pub(super) fn write_persisted_ui_prefs(
    data_dir: &Path,
    mode: ThemeMode,
    pref: ThemePreference,
    active_stage_theme_id: Option<&str>,
    auto_check_updates: Option<bool>,
) -> Result<(), String> {
    let path = data_dir.join("agent").join("ui-prefs.json");
    let existing = read_ui_prefs_file(data_dir).unwrap_or_default();
    let stage_id = active_stage_theme_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or(existing.active_stage_theme_id);
    let prefs = UiPrefsFile {
        theme: Some(match mode {
            ThemeMode::Light => "light".to_string(),
            ThemeMode::Dark => "dark".to_string(),
        }),
        theme_preference: Some(match pref {
            ThemePreference::Light => "light".to_string(),
            ThemePreference::Dark => "dark".to_string(),
            ThemePreference::System => "system".to_string(),
        }),
        active_stage_theme_id: stage_id,
        auto_check_updates: auto_check_updates.or(existing.auto_check_updates),
        whats_new_seen: existing.whats_new_seen,
        panel_sizes: existing.panel_sizes,
        permissions: existing.permissions,
    };
    let bytes = serde_json::to_vec(&prefs).map_err(|e| format!("encode ui-prefs failed: {e}"))?;
    write_atomic_fast(&path, &bytes, FILE_MODE)
        .map_err(|e| format!("save ui-prefs failed: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use kino_agent::ServiceConfig;

    use super::super::tests::{TempDir, wait_for_sync_until};
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn save_settings_preserves_rotate_mode_stage_theme_across_syncs() {
        let temp = TempDir::new("rotate-stage");
        let mut cfg = ServiceConfig::new(&temp.path);
        cfg.no_outside = true;
        let service = Arc::new(AgentService::open(cfg).expect("open AgentService"));

        let bridge =
            LiveDesktopBridge::start(Arc::clone(&service), tokio::runtime::Handle::current());
        let mut wake = bridge.subscribe_wake();

        let settings = SettingsState {
            stage_mode: StageBackgroundMode::Rotate,
            pinned_stage_id: "rain-glass".to_string(),
            stage_theme_id: "mist-pine".to_string(),
            ..SettingsState::default()
        };

        bridge.send(UiCommand::SaveSettings {
            settings: Box::new(settings),
            rev: 7,
        });
        let (patch, _) =
            wait_for_sync_until(&bridge, &mut wake, |p, _| p.stage_theme_id == "mist-pine").await;
        assert_eq!(patch.settings_rev, 7);
        assert_eq!(patch.stage_theme_id, "mist-pine");
        assert_eq!(patch.synced_settings.stage_theme_id, "mist-pine");
        assert_eq!(patch.synced_settings.pinned_stage_id, "rain-glass");
    }

    #[test]
    fn panel_sizes_persist_and_survive_ui_prefs_updates() {
        let dir = std::env::temp_dir().join(format!("kino-panel-sizes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        assert_eq!(read_panel_sizes(&dir), crate::state::PanelSizes::default());

        let saved = crate::state::PanelSizes {
            drawer_width: Some(520.0),
            timeline_height: Some(380.0),
            stacked_drawer_height: Some(310.0),
        };
        save_panel_sizes(&dir, &saved).expect("save panel sizes");
        assert_eq!(read_panel_sizes(&dir), saved);

        // Saving theme/settings prefs must never erase panel_sizes.
        write_persisted_ui_prefs(
            &dir,
            ThemeMode::Light,
            ThemePreference::Light,
            Some("still-water"),
            Some(false),
        )
        .expect("write ui prefs");
        assert_eq!(read_panel_sizes(&dir), saved);
        assert_eq!(read_persisted_theme_mode(&dir), Some(ThemeMode::Light));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn permissions_prefs_persist_and_survive_ui_prefs_updates() {
        let dir = std::env::temp_dir().join(format!("kino-perm-prefs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        assert_eq!(read_permissions_prefs(&dir), PermissionsPrefs::default());

        let saved = PermissionsPrefs {
            dismissed: true,
            checked_folders: vec!["desktop".to_string(), "downloads".to_string()],
        };
        save_permissions_prefs(&dir, &saved).expect("save permissions prefs");
        assert_eq!(read_permissions_prefs(&dir), saved);

        // Saving theme/settings prefs must never erase permissions prefs.
        write_persisted_ui_prefs(
            &dir,
            ThemeMode::Dark,
            ThemePreference::Dark,
            Some("rain-glass"),
            Some(true),
        )
        .expect("write ui prefs");
        assert_eq!(read_permissions_prefs(&dir), saved);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn performance_and_the_agent_picked_last_survive_saving() {
        use crate::settings::PerfPreset;
        let storage = CachedStorageSnapshot {
            measured_at: Instant::now(),
            storage_bytes: 0,
            preview_cache_used_bytes: 0,
            frame_cache_used_bytes: 0,
            render_cache_used_bytes: 0,
            installed_stage_packs: Vec::new(),
            ffmpeg_ok: true,
            ffprobe_ok: true,
            gifski_ok: true,
        };
        let data_dir = Path::new("/tmp/kino-perf-roundtrip");
        let agents = ["Claude Code", "Codex", "Antigravity"];
        for (preset, agent) in PerfPreset::ALL.into_iter().zip(agents) {
            let mut ui = SettingsState::default();
            let (frames, free_mem, helpers) = preset.values();
            ui.render_frames_at_once = frames;
            ui.render_free_mem_pct = free_mem;
            ui.max_helper_agents = helpers;
            ui.selected_agent_app = agent.to_string();

            let mut dash = kino_schema::DashboardSettings::default();
            apply_ui_settings_to_schema(&ui, &mut dash);

            let synced = build_synced_settings(
                &dash,
                data_dir,
                &storage,
                "concrete",
                Some(ThemeMode::Dark),
                Some(ThemePreference::Dark),
                &[],
            );
            assert_eq!(PerfPreset::of(&synced), Some(preset));
            assert_eq!(synced.selected_agent_app, agent);
        }
    }
}
