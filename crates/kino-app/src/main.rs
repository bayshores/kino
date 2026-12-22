//! Unified single binary for kino (`kino-app`):
//! - `--snapshot <dir|file.png> [--theme dark|light|both] [--matrix]`: focus-free offscreen
//!   Metal PNG capture for visual verification.
//! - CLI subcommands (`mcp`, `serve`, `setup`, `doctor`, `watch`, `version`, `--help`) and
//!   all 10 agent verbs (`status`, `edit`, `check`, `inspect`, `look`, `render`, `notes`,
//!   `library`, `project`, `history`): delegates directly to `kino_cli::run_argv`.
//! - No subcommand: launches the native macOS GPUI desktop app with bundled fonts,
//!   in-process `AgentService`, background loopback `kino-server`, and macOS `NSWorkspace`
//!   accessibility integration (Reduce Motion / Reduce Transparency).

mod crash;
mod dispatch;
mod runtime;

use std::fs;
use std::sync::Arc;

use gpui::{
    App, Bounds, Menu, MenuItem, OsAction, TitlebarOptions, WindowBounds, WindowHandle,
    WindowOptions, actions, point, prelude::*, px, size,
};
use kino_platform::{InstanceLock, parse_desktop_link, set_dock_badge, sync_gpui_reduce_motion};
use kino_ui::live_bridge::build_clean_empty_state;
use kino_ui::{
    AboutKino, AppScreen, AppState, BundledFonts, CheckForUpdates, CloseWindow, CopyText, CutText,
    DockLayout, DrawerTab, Geometry, GoProjects, GoSettings, GoYourVideo, HideApp, HideOtherApps,
    KinoWorkspaceView, MinimizeWindow, OpenLicenses, OpenPalette, OpenPermissions, OpenProjectPage,
    OpenReleaseNotes, OpenTools, OverlayState, PasteText, RedoTurn, SelectAll, SettingsSection,
    ShowAllApps, StageMode, StartRender, StepBack, StepForward, ThemeMode, ThemePreference,
    ToggleDrawer, ToggleFollowAgent, ToggleFullScreen, TogglePlay, ToggleShortcuts, ToggleTheme,
    ToggleTimeline, UndoTurn, ZoomWindow, capture_workspace_png, register_bundled_fonts,
    register_workspace_keybindings,
};

actions!(kino_app, [QuitApp]);

struct DesktopSessionGuard {
    _instance_lock: Option<InstanceLock>,
    runtime: Option<Arc<DesktopRuntime>>,
}

impl gpui::Global for DesktopSessionGuard {}

use crate::dispatch::{DesktopOptions, LaunchMode, SnapshotOptions, parse_launch_mode};
use crate::runtime::DesktopRuntime;

/// The `kino` command is a link to this program. Run through it, the program would look for its
/// helpers and fonts beside the link, so it starts again from its real place; with no words
/// after `kino` it opens the app the way the Dock does, so a second window never starts.
fn leave_command_link(args: &[String]) {
    use std::os::unix::process::CommandExt;
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if !exe.is_symlink() {
        return;
    }
    let Ok(real) = exe.canonicalize() else {
        return;
    };
    let app = real
        .ancestors()
        .nth(3)
        .filter(|folder| folder.extension().is_some_and(|ext| ext == "app") && args.is_empty());
    let err = match app {
        Some(app) => std::process::Command::new("open").arg(app).exec(),
        None => std::process::Command::new(&real).args(args).exec(),
    };
    eprintln!("kino could not start from {}: {err}", real.display());
    std::process::exit(1);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    leave_command_link(&args);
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
        .thread_stack_size(kino_agent::WORKER_STACK)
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
    kino_platform::notify::disable_notifications();
    kino_platform::disable_media_keys();
    kino_platform::disable_taps();
    if let Some(script_path) = &opts.drive {
        return run_drive(&opts, script_path);
    }
    let is_single_png = !opts.matrix
        && opts
            .output
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("png"));

    if is_single_png {
        let theme_mode = opts
            .theme
            .modes()
            .into_iter()
            .next()
            .unwrap_or(ThemeMode::Dark);
        let mut state = build_fixture(opts.fixture.as_deref().unwrap_or("populated"));
        state.settings.theme_mode = theme_mode;
        state.settings.theme_preference = match theme_mode {
            ThemeMode::Dark => ThemePreference::Dark,
            ThemeMode::Light => ThemePreference::Light,
        };
        match capture_workspace_png(
            state,
            opts.width.round() as u32,
            opts.height.round() as u32,
            &opts.output,
        ) {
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

/// Plays an interaction script offscreen and saves its frames into the snapshot folder.
fn run_drive(opts: &SnapshotOptions, script_path: &std::path::Path) {
    let fail = |message: String| -> ! {
        eprintln!("drive failed: {message}");
        std::process::exit(1);
    };
    let source = fs::read_to_string(script_path).unwrap_or_else(|err| fail(err.to_string()));
    let steps = kino_ui::parse_drive_script(&source).unwrap_or_else(|err| fail(err));
    let theme_mode = opts
        .theme
        .modes()
        .into_iter()
        .next()
        .unwrap_or(ThemeMode::Dark);
    // With --data-dir the script plays on that folder's real videos through the engine link.
    let runtime = opts
        .data_dir
        .clone()
        .map(|dir| DesktopRuntime::start_offscreen(dir).unwrap_or_else(|err| fail(err)));
    let (mut state, active_doc) = match &runtime {
        Some(rt) => rt.build_initial_state(Default::default(), Some(theme_mode)),
        None => (
            build_fixture(opts.fixture.as_deref().unwrap_or("populated")),
            None,
        ),
    };
    state.settings.theme_mode = theme_mode;
    state.settings.theme_preference = match theme_mode {
        ThemeMode::Dark => ThemePreference::Dark,
        ThemeMode::Light => ThemePreference::Light,
    };
    // The folder's crash notice shows as it would at launch; the drive records no launch.
    state.crash_log = opts
        .data_dir
        .as_deref()
        .and_then(crash::newest_since_last_launch);
    let bridge = runtime.as_ref().map(|rt| rt.live_bridge.clone());
    let played = kino_ui::drive_workspace_with(
        state,
        opts.width,
        opts.height,
        &steps,
        &opts.output,
        move |view, cx| {
            if let Some(doc) = active_doc {
                view.set_active_document(doc);
            }
            // The folder's saved theme syncs in after the first frame; the asked one stays.
            view.keep_theme(theme_mode);
            if let Some(bridge) = bridge {
                view.attach_live_bridge(bridge, cx);
            }
        },
    );
    match played {
        Ok(files) => println!(
            "drive saved {} frames in {}",
            files.len(),
            opts.output.display()
        ),
        Err(err) => fail(err),
    }
}

fn build_fixture(name: &str) -> AppState {
    match name.to_ascii_lowercase().as_str() {
        "empty" | "empty-1s" => AppState::demo_empty_1s(),
        "agent-working" => AppState::demo_agent_working(true),
        "agent-working-file" => AppState::demo_agent_working(false),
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
        "settings" => {
            let mut s = AppState::demo_populated();
            s.screen = AppScreen::Settings(SettingsSection::General);
            s
        }
        "permissions" => {
            let mut s = AppState::demo_populated();
            s.overlay = OverlayState::Permissions;
            s.permissions = kino_platform::MacPermissionsSnapshot {
                screen_recording: kino_platform::PermissionStatus::Allowed,
                input_monitoring: kino_platform::PermissionStatus::NotAsked,
                accessibility: kino_platform::PermissionStatus::Allowed,
                microphone: kino_platform::PermissionStatus::NotAsked,
                notifications: kino_platform::PermissionStatus::Denied,
                desktop: kino_platform::FolderStatus::Allowed,
                documents: kino_platform::FolderStatus::NotChecked,
                downloads: kino_platform::FolderStatus::Denied,
            };
            s.permissions_pending_restart = vec![kino_platform::PermissionKind::InputMonitoring];
            s.permissions_can_relaunch = true;
            s.permissions_active_step = Some(kino_platform::PermissionKind::Microphone);
            s
        }
        // Activity with two found sounds to mark use or no.
        "studying" => {
            use kino_ui::state::FoundRef;
            let mut s = AppState::demo_populated();
            s.drawer_open = true;
            s.drawer_tab = kino_ui::DrawerTab::Activity;
            s.studying.found = ["Whoosh", "Paper swish"]
                .into_iter()
                .map(|title| FoundRef {
                    id: format!("fixture:{title}"),
                    title: title.to_string(),
                    length_label: "0:02".to_string(),
                    sound: true,
                    ..FoundRef::default()
                })
                .collect();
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
            s.settings.theme_preference = match mode {
                ThemeMode::Dark => ThemePreference::Dark,
                ThemeMode::Light => ThemePreference::Light,
            };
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
        jobs.push((
            format!("projects-{tag}.png"),
            with_mode(projects),
            1280,
            800,
        ));

        let mut settings = AppState::demo_populated();
        settings.screen = AppScreen::Settings(SettingsSection::General);
        jobs.push((
            format!("settings-{tag}.png"),
            with_mode(settings),
            1280,
            800,
        ));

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
            jobs.push((
                format!("drawer-activity-{tag}.png"),
                with_mode(activity),
                1280,
                800,
            ));

            let mut storyboard = AppState::demo_populated();
            storyboard.stage_mode = StageMode::Storyboard;
            jobs.push((
                format!("storyboard-{tag}.png"),
                with_mode(storyboard),
                1280,
                800,
            ));

            let mut palette = AppState::demo_populated();
            palette.overlay = OverlayState::Palette {
                query: String::new(),
            };
            jobs.push((
                format!("overlay-palette-{tag}.png"),
                with_mode(palette),
                1280,
                800,
            ));
        }
    }

    jobs
}

fn build_app_menus() -> Vec<Menu> {
    vec![
        Menu {
            name: "kino".into(),
            items: vec![
                MenuItem::action("About kino", AboutKino),
                MenuItem::action("Check for Updates...", CheckForUpdates),
                MenuItem::separator(),
                MenuItem::action("Settings...", GoSettings),
                MenuItem::action("Mac Permissions...", OpenPermissions),
                MenuItem::separator(),
                MenuItem::action("Hide kino", HideApp),
                MenuItem::action("Hide Others", HideOtherApps),
                MenuItem::action("Show All", ShowAllApps),
                MenuItem::separator(),
                MenuItem::action("Quit kino", QuitApp),
            ],
            disabled: false,
        },
        Menu {
            name: "File".into(),
            items: vec![
                MenuItem::action("All Videos", GoProjects),
                MenuItem::separator(),
                MenuItem::action("Render / Export", StartRender),
                MenuItem::separator(),
                MenuItem::action("Close Window", CloseWindow),
            ],
            disabled: false,
        },
        Menu {
            name: "Edit".into(),
            items: vec![
                MenuItem::action("Undo", UndoTurn),
                MenuItem::action("Redo", RedoTurn),
                MenuItem::separator(),
                MenuItem::os_action("Cut", CutText, OsAction::Cut),
                MenuItem::os_action("Copy", CopyText, OsAction::Copy),
                MenuItem::os_action("Paste", PasteText, OsAction::Paste),
                MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
                MenuItem::separator(),
                MenuItem::action("Command Palette...", OpenPalette),
            ],
            disabled: false,
        },
        Menu {
            name: "View".into(),
            items: vec![
                MenuItem::action("Your Video", GoYourVideo),
                MenuItem::action("Add a Tool", OpenTools),
                MenuItem::separator(),
                MenuItem::action("Toggle Timeline", ToggleTimeline),
                MenuItem::action("Show/Hide Notes", ToggleDrawer),
                MenuItem::action("Toggle Dark / Light Theme", ToggleTheme),
                MenuItem::separator(),
                MenuItem::action("Keyboard Shortcuts", ToggleShortcuts),
                MenuItem::separator(),
                MenuItem::action("Toggle Full Screen", ToggleFullScreen),
            ],
            disabled: false,
        },
        Menu {
            name: "Playback".into(),
            items: vec![
                MenuItem::action("Play / Pause", TogglePlay),
                MenuItem::action("Step Back", StepBack),
                MenuItem::action("Step Forward", StepForward),
                MenuItem::separator(),
                MenuItem::action("Follow Edits", ToggleFollowAgent),
            ],
            disabled: false,
        },
        Menu {
            name: "Window".into(),
            items: vec![
                MenuItem::action("Minimize", MinimizeWindow),
                MenuItem::action("Zoom", ZoomWindow),
            ],
            disabled: false,
        },
        Menu {
            name: "Help".into(),
            items: vec![
                MenuItem::action("Keyboard Shortcuts", ToggleShortcuts),
                MenuItem::separator(),
                MenuItem::action("Release Notes", OpenReleaseNotes),
                MenuItem::action("kino on GitHub", OpenProjectPage),
                MenuItem::separator(),
                MenuItem::action("Licenses", OpenLicenses),
            ],
            disabled: false,
        },
    ]
}

fn run_desktop(opts: DesktopOptions) {
    let data_dir = opts
        .data_dir
        .unwrap_or_else(kino_cli::client::default_data_dir);
    let data_dir_label = data_dir.display().to_string();
    // A crash log from the last session shows as a notice; from now on panics leave one.
    crash::keep_notice(crash::check_at_launch(
        &data_dir,
        std::time::SystemTime::now(),
    ));
    crash::install(&data_dir);

    // Acquire single-instance advisory lock (keeps .kino.lock held for app lifetime).
    let _instance_lock = match InstanceLock::acquire(&data_dir) {
        Ok(lock) => Some(lock),
        Err(err) => {
            eprintln!("kino-app: instance lock notice: {err}");
            None
        }
    };

    let desktop_runtime = match DesktopRuntime::start(data_dir) {
        Ok(rt) => Some(Arc::new(rt)),
        Err(err) => {
            eprintln!("kino-app: starting without persisted workspace: {err}");
            None
        }
    };

    let app = gpui_platform::application();
    let (link_tx, link_rx) = tokio::sync::mpsc::unbounded_channel::<Arrival>();
    let notice_tx = link_tx.clone();
    let link_rx = std::sync::Mutex::new(Some(link_rx));

    app.on_open_urls(move |urls| {
        for raw in urls {
            if let Some(link) = parse_desktop_link(&raw) {
                let _ = link_tx.send(Arrival::Link(link));
            }
        }
    });
    // Cmd+W and the red button close the window; kino keeps running (its agents still reach
    // it), and a click on the Dock icon opens the window again.
    app.on_reopen(|cx| {
        if workspace_window(cx).is_none()
            && let Some(launch) = cx.try_global::<WindowLaunch>().cloned()
        {
            open_workspace_window(cx, &launch).detach();
        }
    });

    app.run(move |cx: &mut App| {
        let fonts = register_bundled_fonts(cx);
        register_workspace_keybindings(cx);
        cx.bind_keys([gpui::KeyBinding::new("cmd-q", QuitApp, None)]);
        cx.on_action(|_: &QuitApp, cx| cx.quit());
        cx.set_menus(build_app_menus());

        // Clicks on notifications are answered by the engine, with or without a window; only one
        // that asks for the app brings it forward. Set before launch ends, so the click that
        // started kino arrives too.
        if let Some(bridge) = desktop_runtime.as_ref().map(|rt| rt.live_bridge.clone()) {
            let notice_tx = notice_tx.clone();
            kino_platform::notify::on_notification_answer(move |answer| {
                let notice_tx = notice_tx.clone();
                bridge.answer_notice(answer, move |project_id| {
                    let _ = notice_tx.send(Arrival::Project(project_id));
                });
            });
        }

        // Keep the single-instance lock, loopback HTTP server (runtime.json), and Tokio
        // runtime powering LiveDesktopBridge alive for the full lifetime of the app.
        cx.set_global(DesktopSessionGuard {
            _instance_lock,
            runtime: desktop_runtime,
        });
        cx.on_app_quit(|cx| {
            if cx.has_global::<DesktopSessionGuard>() {
                let _ = cx.remove_global::<DesktopSessionGuard>();
            }
            async {}
        })
        .detach();
        kino_platform::notify::refresh_notification_permission();

        let launch = WindowLaunch {
            fonts,
            width: opts.width,
            height: opts.height,
            theme: opts.theme,
            data_dir_label,
        };
        let opened = open_workspace_window(cx, &launch);
        cx.set_global(launch.clone());

        // The keyboard's play/pause keys reach the open window; Now Playing names its video.
        let (key_tx, mut key_rx) =
            tokio::sync::mpsc::unbounded_channel::<kino_platform::MediaKeyAction>();
        if kino_platform::start_media_keys(move |action| {
            let _ = key_tx.send(action);
        }) {
            cx.spawn(async move |cx| {
                while let Some(action) = key_rx.recv().await {
                    if let Some(window_handle) = cx.update(workspace_window) {
                        cx.update(|cx| {
                            let _ = window_handle.update(cx, |view, _window, cx| {
                                view.handle_media_key(action, cx);
                            });
                        });
                    }
                }
            })
            .detach();
        }

        let incoming_links_rx = link_rx.lock().ok().and_then(|mut slot| slot.take());
        cx.spawn(async move |cx| {
            if let Err(err) = opened.await {
                eprintln!("kino-app: open window failed: {err}");
                return;
            }

            let Some(mut rx) = incoming_links_rx else {
                return;
            };

            // Deliver any `kino://` links and notification clicks queued during launch and stay
            // subscribed (zero-poll) for every one arriving while kino runs, opening the window
            // again if it was closed.
            while let Some(arrival) = rx.recv().await {
                let shown = cx.update(workspace_window);
                let window_handle = match shown {
                    Some(handle) => handle,
                    None => match cx.update(|cx| open_workspace_window(cx, &launch)).await {
                        Ok(handle) => handle,
                        Err(_) => continue,
                    },
                };
                cx.update(|cx| {
                    cx.activate(true);
                    let _ = window_handle.update(cx, |view, window, cx| {
                        window.activate_window();
                        match arrival {
                            Arrival::Link(link) => view.handle_desktop_link(link, cx),
                            Arrival::Project(id) if id.is_empty() => {}
                            Arrival::Project(id) => view.open_project_by_id(id, cx),
                        }
                    });
                });
            }
        })
        .detach();
    });
}

/// Something outside the window that brings kino forward.
enum Arrival {
    Link(kino_platform::DesktopLink),
    /// The project a notification was about; empty when it named none.
    Project(String),
}

/// What a workspace window is opened with, at launch and again after it was closed.
#[derive(Clone)]
struct WindowLaunch {
    fonts: BundledFonts,
    width: f32,
    height: f32,
    theme: Option<ThemeMode>,
    data_dir_label: String,
}

impl gpui::Global for WindowLaunch {}

/// The open workspace window, if there is one.
fn workspace_window(cx: &mut App) -> Option<WindowHandle<KinoWorkspaceView>> {
    cx.windows()
        .into_iter()
        .find_map(|window| window.downcast::<KinoWorkspaceView>())
}

/// Opens the workspace window on the engine's current state.
fn open_workspace_window(
    cx: &mut App,
    launch: &WindowLaunch,
) -> gpui::Task<gpui::Result<WindowHandle<KinoWorkspaceView>>> {
    let a11y = sync_gpui_reduce_motion(cx);
    let window_background = a11y.window_background_appearance(true);
    let runtime = cx
        .try_global::<DesktopSessionGuard>()
        .and_then(|guard| guard.runtime.clone());

    let (mut initial_state, active_doc) = match &runtime {
        Some(rt) => rt.build_initial_state(a11y, launch.theme),
        None => (
            build_clean_empty_state(&a11y, launch.theme, launch.data_dir_label.clone()),
            None,
        ),
    };
    initial_state.crash_log = crash::take_notice();

    let needs_count = u32::try_from(initial_state.needs_items.len()).unwrap_or(999);
    set_dock_badge((needs_count > 0).then_some(needs_count));

    let agent_service = runtime.as_ref().map(|rt| Arc::clone(&rt.service));
    let live_bridge = runtime.as_ref().map(|rt| rt.live_bridge.clone());
    let fonts = launch.fonts.clone();
    let theme = launch.theme;

    let bounds = Bounds {
        origin: point(px(60.0), px(60.0)),
        size: size(px(launch.width.max(640.0)), px(launch.height.max(520.0))),
    };
    let (tl_x, tl_y) = Geometry::MAC_TRAFFIC_LIGHT_POS;

    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(640.0), px(520.0))),
            titlebar: Some(TitlebarOptions {
                title: Some("kino".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(tl_x), px(tl_y))),
            }),
            window_background,
            ..Default::default()
        },
        move |_window, cx| {
            cx.new(|cx| {
                let mut view = KinoWorkspaceView::new(initial_state, fonts, agent_service, cx);
                if let Some(doc) = active_doc {
                    view.set_active_document(doc);
                }
                if let Some(theme) = theme {
                    view.keep_theme(theme);
                }
                if let Some(bridge) = live_bridge {
                    view.attach_live_bridge(bridge, cx);
                    view.turn_on_sound();
                    view.open_permissions_if_needed(cx);
                }
                view
            })
        },
    )
}
