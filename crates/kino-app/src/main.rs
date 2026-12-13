//! Unified single binary for kino (`kino-app`):
//! - `--snapshot <dir|file.png> [--theme dark|light|both] [--matrix]`: focus-free offscreen
//!   Metal PNG capture for visual verification.
//! - CLI subcommands (`mcp`, `serve`, `setup`, `doctor`, `watch`, `version`, `--help`) and
//!   all 10 agent verbs (`status`, `edit`, `check`, `inspect`, `look`, `render`, `notes`,
//!   `library`, `project`, `history`): delegates directly to `kino_cli::run_argv`.
//! - No subcommand: launches the native macOS GPUI desktop app with bundled fonts,
//!   in-process `AgentService`, background loopback `kino-server`, and macOS `NSWorkspace`
//!   accessibility integration (Reduce Motion / Reduce Transparency).

mod dispatch;
mod runtime;

use std::fs;
use std::path::Path;
use std::sync::Arc;

use gpui::{
    App, Bounds, TitlebarOptions, WindowBounds, WindowOptions, point, prelude::*, px, size,
};
use kino_platform::sync_gpui_reduce_motion;
use kino_ui::{
    AppScreen, AppState, DockLayout, DrawerTab, Geometry, KinoWorkspaceView, OverlayState,
    SettingsSection, StageMode, StudioTab, ThemeMode, capture_workspace_png,
    register_bundled_fonts, register_workspace_keybindings,
};

use crate::dispatch::{DesktopOptions, LaunchMode, SnapshotOptions, parse_launch_mode};
use crate::runtime::DesktopRuntime;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = match parse_launch_mode(&args) {
        Ok(mode) => mode,
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(2);
        }
    };

    match mode {
        LaunchMode::Cli(cli_args) => run_cli(&cli_args),
        LaunchMode::Snapshot(opts) => run_snapshot(opts),
        LaunchMode::Desktop(opts) => run_desktop(opts),
    }
}

fn run_cli(args: &[String]) {
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("Failed to start async runtime: {err}");
            std::process::exit(1);
        }
    };
    let code = rt.block_on(kino_cli::run_argv(args));
    if code != 0 {
        std::process::exit(code);
    }
}

fn run_snapshot(opts: SnapshotOptions) {
    let is_single_png = !opts.matrix
        && opts
            .output
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("png"));

    if is_single_png {
        let theme_mode = opts.theme.modes().into_iter().next().unwrap_or(ThemeMode::Dark);
        let mut state = build_fixture(opts.fixture.as_deref().unwrap_or("populated"));
        state.settings.theme_mode = theme_mode;
        match capture_workspace_png(state, opts.width.round() as u32, opts.height.round() as u32, &opts.output) {
            Ok(()) => {
                println!(
                    "snapshot saved: {} ({}x{}, {})",
                    opts.output.display(),
                    opts.width.round() as u32,
                    opts.height.round() as u32,
                    theme_mode.label()
                );
                return;
            }
            Err(err) => {
                eprintln!("snapshot failed: {err}");
                std::process::exit(1);
            }
        }
    }

    if let Err(err) = fs::create_dir_all(&opts.output) {
        eprintln!("create snapshot directory failed: {err}");
        std::process::exit(1);
    }

    let modes = if opts.matrix {
        vec![ThemeMode::Dark, ThemeMode::Light]
    } else {
        opts.theme.modes()
    };

    let jobs = build_snapshot_jobs(&opts, &modes);
    for (filename, state, w, h) in jobs {
        let path = opts.output.join(&filename);
        if let Err(err) = capture_workspace_png(state, w, h, &path) {
            eprintln!("snapshot failed ({}): {err}", path.display());
            std::process::exit(1);
        }
        println!("snapshot saved: {} ({w}x{h})", path.display());
    }
}

fn build_fixture(name: &str) -> AppState {
    match name.to_ascii_lowercase().as_str() {
        "empty" | "empty-1s" => AppState::demo_empty_1s(),
        "new" | "new-video" => AppState::demo_new_video(DockLayout::TahoeGlass),
        "decision" | "try" => AppState::demo_decision_try(),
        "reference" | "sound" => AppState::demo_reference_sound(),
        "storyboard" => {
            let mut s = AppState::demo_populated();
            s.stage_mode = StageMode::Storyboard;
            s
        }
        "projects" => {
            let mut s = AppState::demo_populated();
            s.screen = AppScreen::Projects;
            s
        }
        "studio" | "library" => {
            let mut s = AppState::demo_populated();
            s.screen = AppScreen::Studio(StudioTab::Library);
            s
        }
        "references" => {
            let mut s = AppState::demo_populated();
            s.screen = AppScreen::Studio(StudioTab::References);
            s
        }
        "settings" => {
            let mut s = AppState::demo_populated();
            s.screen = AppScreen::Settings(SettingsSection::Appearance);
            s
        }
        _ => AppState::demo_populated(),
    }
}

fn build_snapshot_jobs(
    opts: &SnapshotOptions,
    modes: &[ThemeMode],
) -> Vec<(String, AppState, u32, u32)> {
    let mut jobs: Vec<(String, AppState, u32, u32)> = Vec::new();

    for &mode in modes {
        let tag = mode.label().to_ascii_lowercase();
        let with_mode = |mut s: AppState| {
            s.settings.theme_mode = mode;
            s
        };

        // Core breakpoints on populated Live stage
        jobs.push((
            format!("live-wide-1440-{tag}.png"),
            with_mode(AppState::demo_populated()),
            1440,
            900,
        ));
        jobs.push((
            format!("live-wide-1160-{tag}.png"),
            with_mode(AppState::demo_populated()),
            1160,
            760,
        ));
        jobs.push((
            format!("live-medium-900-{tag}.png"),
            with_mode(AppState::demo_populated()),
            900,
            700,
        ));
        jobs.push((
            format!("live-narrow-640-{tag}.png"),
            with_mode(AppState::demo_populated()),
            640,
            900,
        ));

        // Morphing Stage modes
        jobs.push((
            format!("new-video-{tag}.png"),
            with_mode(AppState::demo_new_video(DockLayout::TahoeGlass)),
            1280,
            800,
        ));
        jobs.push((
            format!("decision-try-{tag}.png"),
            with_mode(AppState::demo_decision_try()),
            1280,
            800,
        ));
        jobs.push((
            format!("reference-sound-{tag}.png"),
            with_mode(AppState::demo_reference_sound()),
            1280,
            800,
        ));

        // 3 Secondary Screens
        let mut projects = AppState::demo_populated();
        projects.screen = AppScreen::Projects;
        jobs.push((format!("projects-{tag}.png"), with_mode(projects), 1280, 800));

        let mut studio = AppState::demo_populated();
        studio.screen = AppScreen::Studio(StudioTab::Library);
        jobs.push((format!("studio-{tag}.png"), with_mode(studio), 1280, 800));

        let mut settings = AppState::demo_populated();
        settings.screen = AppScreen::Settings(SettingsSection::Appearance);
        jobs.push((format!("settings-{tag}.png"), with_mode(settings), 1280, 800));

        if opts.matrix {
            // Empty 1-second project + Drawer tabs + Storyboard + Overlays
            jobs.push((
                format!("live-empty-1160-{tag}.png"),
                with_mode(AppState::demo_empty_1s()),
                1160,
                760,
            ));

            let mut activity = AppState::demo_populated();
            activity.drawer_tab = DrawerTab::Activity;
            jobs.push((format!("drawer-activity-{tag}.png"), with_mode(activity), 1280, 800));

            let mut project_tab = AppState::demo_populated();
            project_tab.drawer_tab = DrawerTab::Project;
            jobs.push((format!("drawer-project-{tag}.png"), with_mode(project_tab), 1280, 800));

            let mut storyboard = AppState::demo_populated();
            storyboard.stage_mode = StageMode::Storyboard;
            jobs.push((format!("storyboard-{tag}.png"), with_mode(storyboard), 1280, 800));

            let mut palette = AppState::demo_populated();
            palette.overlay = OverlayState::Palette {
                query: String::new(),
            };
            jobs.push((format!("overlay-palette-{tag}.png"), with_mode(palette), 1280, 800));
        }
    }

    jobs
}

fn run_desktop(opts: DesktopOptions) {
    let data_dir = opts
        .data_dir
        .unwrap_or_else(kino_cli::client::default_data_dir);

    let desktop_runtime = match DesktopRuntime::start(data_dir) {
        Ok(rt) => Some(Arc::new(rt)),
        Err(err) => {
            eprintln!("kino-app: starting without persisted workspace: {err}");
            None
        }
    };

    gpui_platform::application().run(move |cx: &mut App| {
        let fonts = register_bundled_fonts(cx);
        register_workspace_keybindings(cx);

        let a11y = sync_gpui_reduce_motion(cx);
        let window_background = a11y.window_background_appearance(true);

        let (initial_state, active_doc) = match &desktop_runtime {
            Some(rt) => rt.build_initial_state(a11y, opts.theme),
            None => {
                let mut state = AppState::demo_new_video(DockLayout::TahoeGlass);
                state.settings.theme_mode = opts.theme.unwrap_or(if a11y.is_dark_appearance {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                });
                state.settings.reduce_motion = a11y.reduce_motion;
                state.settings.reduce_transparency = a11y.reduce_transparency;
                (state, None)
            }
        };

        let agent_service = desktop_runtime.as_ref().map(|rt| Arc::clone(&rt.service));
        let runtime_keepalive = desktop_runtime.clone();

        let bounds = Bounds {
            origin: point(px(60.0), px(60.0)),
            size: size(px(opts.width), px(opts.height)),
        };
        let (tl_x, tl_y) = Geometry::MAC_TRAFFIC_LIGHT_POS;

        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("kino".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(tl_x), px(tl_y))),
                }),
                window_background,
                ..Default::default()
            },
            move |_window, cx| {
                let _keep_server_alive = runtime_keepalive.clone();
                cx.new(|cx| {
                    let mut view = KinoWorkspaceView::new(
                        initial_state.clone(),
                        fonts.clone(),
                        agent_service.clone(),
                        cx,
                    );
                    if let Some(doc) = active_doc.clone() {
                        view.set_active_document(doc);
                    }
                    view
                })
            },
        )
        .detach_and_log_err(cx);

        let _ = Path::new("");
    });
}
