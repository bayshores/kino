//! Named states for snapshot runs (`kino --snapshot ... --fixture <name>`, and the drive
//! script's `state <name>` step), so every screen can be photographed without a real session.
//! Nothing here runs in a normal launch. Pictures come from the files given with `--picture`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use gpui::{Context, RenderImage};
use kino_agent::connections::{AgentLink, CommandLink, Connections};
use kino_agent::providers::ProviderKind;
use kino_agent::recorder::RecordingSnapshot;
use kino_agent::setup::SingleClient;
use kino_agent::shoot_screen::{ShootClip, ShootHand, ShootNow, ShootScreen};
use kino_agent::swarm::{SwarmSession, SwarmWorkerSpec, SwarmWorkerState, SwarmWorkerStatus};

use crate::lanes::LaneBlock;
use crate::shell::KinoWorkspaceView;
use crate::state::{
    ActiveRender, AppScreen, AppState, ChatMessage, CrewMember, DecisionKind, DecisionOption,
    DecisionPayload, DockLayout, DrawerTab, FilmedVideo, FoundRef, LayerKind, OverlayState,
    PlanProgress, ProjectMeta, RecorderTargetMode, RecorderTargetOption, RenderDoneCard,
    RenderFailedCard, SceneSummary, SettingsSection, StageMode, StoryboardShot, TimelineLayer,
    VoiceState,
};

/// The states that follow the design pictures, in the order a session reaches them.
pub const DESIGN_FIXTURES: &[&str] = &[
    "home",
    "home-files",
    "note-files",
    "home-projects",
    "home-news",
    "tools",
    "first-minute",
    "cutting",
    "team",
    "mixing",
    "pick",
    "waiting",
    "finished",
    "saving",
    "saved",
    "problem",
    "playing",
    "settings",
    "settings-video",
    "settings-news",
    "recorder",
    "recorder-running",
    "filming",
    "filming-ready",
    "filming-sign-in",
    "filming-from-home",
    "filming-elsewhere",
];

/// The older general states.
pub(crate) const BASE_FIXTURES: &[&str] = &[
    "populated",
    "empty",
    "agent-working",
    "agent-working-file",
    "new",
    "decision",
    "reference",
    "storyboard",
    "permissions",
    "studying",
];

/// Whether `name` is a fixture; the error lists the names there are.
pub fn check_fixture_name(name: &str) -> Result<(), String> {
    if DESIGN_FIXTURES.contains(&name) || BASE_FIXTURES.contains(&name) {
        return Ok(());
    }
    Err(format!(
        "no fixture named \"{name}\" (there are: {}, {})",
        DESIGN_FIXTURES.join(", "),
        BASE_FIXTURES.join(", ")
    ))
}

/// The state named `name`. An unknown name is an error.
pub fn fixture(name: &str) -> Result<AppState, String> {
    check_fixture_name(name)?;
    Ok(match name {
        "home" => home(),
        "home-news" => AppState {
            whats_new_card: true,
            ..home()
        },
        "home-files" => {
            let mut s = home();
            s.new_video_attachments = vec![
                "/tmp/kino-pasted/Pasted picture 1.png".into(),
                "/tmp/Morning ride.mov".into(),
            ];
            s
        }
        "note-files" => {
            let mut s = cutting();
            s.note_files = ["Pasted picture 1.png", "Morning ride.mov"]
                .map(|name| crate::state::NoteFile {
                    name: name.into(),
                    src: format!("/api/media/{name}"),
                })
                .to_vec();
            s
        }
        "home-projects" => {
            let mut s = home();
            s.home_vault_open = true;
            s
        }
        "tools" => {
            let mut s = home();
            s.new_video_prompt = "a flight over the coast at dawn, slow, with".into();
            s.chat_tools = vec!["animation".into()];
            s.tools_open = true;
            s
        }
        "first-minute" => first_minute(),
        "cutting" => cutting(),
        "team" => team(),
        "mixing" => mixing(),
        "pick" => pick(),
        "waiting" => waiting(),
        "finished" => {
            let mut s = coastline();
            s.checks = Some(
                (0..3)
                    .map(|n| crate::state::QualityCheck {
                        id: format!("check-{n}"),
                        severity: crate::state::CheckSeverity::Warning,
                        title: "Text too small".into(),
                        detail: String::new(),
                        frame_time_secs: n as f64,
                    })
                    .collect(),
            );
            say(
                &mut s,
                true,
                "stay on the coast longer and let the water breathe",
            );
            say(
                &mut s,
                false,
                "The coast now stays for five and a half seconds. I made the borders shot \
                 shorter to fit it.",
            );
            s
        }
        "saving" => saving(),
        "saved" => {
            let mut s = saving();
            s.voice = idle();
            s.render_done = Some(RenderDoneCard {
                picture_label: "1080p".into(),
                project_id: s.project.id.clone(),
                is_final: true,
                ..RenderDoneCard::new(
                    "/Users/you/Movies/godspeed Trailer.mp4".into(),
                    Some(38_000_000),
                    Some(46.0),
                )
            });
            s
        }
        "problem" => {
            let mut s = godspeed();
            first_cut_talk(&mut s);
            say(&mut s, true, "looks good, save it");
            say(
                &mut s,
                false,
                "It stopped at 62%. Your edit is safe, and I'll carry on from there.",
            );
            s.render_failed = Some(RenderFailedCard::new(
                &s.project.id,
                "ffmpeg stopped: No space left on device",
            ));
            s.settings.preview_cache_used_bytes = 6_000_000_000;
            s
        }
        "playing" => {
            let mut s = godspeed();
            first_cut_talk(&mut s);
            s.playhead_secs = 6.2;
            select_shot_at_playhead(&mut s);
            s.playing = true;
            s.stage_maximized = true;
            s
        }
        "settings" => settings(SettingsSection::General),
        "settings-video" => settings(SettingsSection::Video),
        "settings-news" => settings(SettingsSection::Updates),
        "recorder" => recorder(),
        "recorder-running" => {
            let mut s = recorder();
            s.recording = true;
            s.recording_elapsed_secs = 42;
            s.recorder_snapshot = RecordingSnapshot {
                active: true,
                id: "rec-1".into(),
                target_label: "godspeed".into(),
                elapsed_secs: 42,
                ..Default::default()
            };
            s
        }
        "filming" => filming(ShootNow::Filming),
        "filming-ready" => filming(ShootNow::GettingReady),
        "filming-sign-in" => filming(ShootNow::SigningIn),
        "filming-from-home" => {
            let mut s = base("new");
            s.filmed_video = filmed_video(true);
            s
        }
        "filming-elsewhere" => {
            let mut s = godspeed();
            s.filmed_video = filmed_video(false);
            s
        }
        _ => base(name),
    })
}

/// A shoot for a video that is not the open one.
fn filmed_video(signs_in: bool) -> Option<FilmedVideo> {
    Some(FilmedVideo {
        project: "another".into(),
        signs_in,
    })
}

/// kino films the person's site for an ad: two clips are done, and the third runs or comes next.
fn filming(now: ShootNow) -> AppState {
    let mut s = godspeed();
    say(&mut s, true, "make an ad for my study app");
    say(
        &mut s,
        false,
        "I'm filming four clips of your site. Tell me if this is the wrong version.",
    );
    work(&mut s, "Filming your site", 2, 6);
    let clip = |name: &str, secs: Option<f64>| ShootClip {
        name: name.into(),
        filmed: secs.map(|secs| (format!("clip-{name}"), secs)),
    };
    let runs = now == ShootNow::Filming;
    s.filming = Some(ShootScreen {
        project: s.project.id.clone(),
        url: "http://localhost:4321/".into(),
        app: None,
        size: (1280.0, 720.0),
        top: 0.0,
        now,
        wish: None,
        clip: runs.then(|| "Open an answer".into()),
        done: if runs { (2, 3) } else { (0, 0) },
        seconds: 16,
        held: false,
        nobody_waits: false,
        clips: vec![
            clip("Home page", Some(6.2)),
            clip("Down to the questions", Some(5.8)),
            clip("Open an answer", None),
            clip("Download button", None),
        ],
        doing: if runs {
            "Clicking \u{201c}what can i study with it?\u{201d}".into()
        } else {
            "Opening localhost:4321".into()
        },
        hand: ShootHand {
            to: (816.0, 253.0),
            ms: 0.0,
        },
        aim: runs.then_some([622.0, 233.0, 435.0, 41.0]),
        picture: PathBuf::new(),
        looks: 1,
    });
    s
}

fn base(name: &str) -> AppState {
    let mut s = AppState::demo_populated();
    match name {
        "empty" => return AppState::demo_empty_1s(),
        "agent-working" => return AppState::demo_agent_working(true),
        "agent-working-file" => return AppState::demo_agent_working(false),
        "new" => return AppState::demo_new_video(DockLayout::TahoeGlass),
        "decision" => return AppState::demo_decision_try(),
        "reference" => return AppState::demo_reference_sound(),
        "storyboard" => s.stage_mode = StageMode::Storyboard,
        "permissions" => {
            use kino_platform::{FolderStatus, PermissionKind, PermissionStatus};
            s.overlay = OverlayState::Permissions;
            s.permissions = kino_platform::MacPermissionsSnapshot {
                screen_recording: PermissionStatus::Allowed,
                input_monitoring: PermissionStatus::NotAsked,
                accessibility: PermissionStatus::Allowed,
                microphone: PermissionStatus::NotAsked,
                notifications: PermissionStatus::Denied,
                desktop: FolderStatus::Allowed,
                documents: FolderStatus::NotChecked,
                downloads: FolderStatus::Denied,
            };
            s.permissions_pending_restart = vec![PermissionKind::InputMonitoring];
            s.permissions_can_relaunch = true;
            s.permissions_active_step = Some(PermissionKind::Microphone);
        }
        // Activity with two found sounds to mark use or no.
        "studying" => {
            s.drawer_open = true;
            s.drawer_tab = DrawerTab::Activity;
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
        }
        _ => {}
    }
    s
}

// ---- Home, Settings and the recorder -------------------------------------------------------

/// Title, id, length in seconds and when it last changed, newest first.
const PROJECTS: [(&str, &str, f64, &str); 9] = [
    ("Interbellum", "interbellum", 72.0, "Today"),
    ("godspeed Trailer", "godspeed-trailer", 46.0, "Today"),
    ("Coastline test", "coastline-test", 46.0, "Yesterday"),
    (
        "godspeed launch trailer",
        "godspeed-launch",
        38.0,
        "Yesterday",
    ),
    ("Dusk crossing", "dusk-crossing", 24.0, "2 days ago"),
    ("Spanish practice", "spanish-practice", 31.0, "3 days ago"),
    ("Snow line", "snow-line", 18.0, "4 days ago"),
    ("Moving borders", "moving-borders", 40.0, "5 days ago"),
    ("Night side", "night-side", 22.0, "6 days ago"),
];

fn projects() -> Vec<ProjectMeta> {
    PROJECTS
        .iter()
        .enumerate()
        .map(|(i, (title, id, secs, when))| ProjectMeta {
            id: (*id).into(),
            title: (*title).into(),
            duration_secs: *secs,
            rev: 40 - i as u64,
            updated_label: (*when).into(),
            aspect_label: "16:9 1080p".into(),
            ..ProjectMeta::default()
        })
        .collect()
}

fn home() -> AppState {
    let mut s = AppState::demo_new_video(DockLayout::TahoeGlass);
    s.projects = projects();
    s.project = s.projects[0].clone();
    s.settings.selected_agent_app = "Claude Code".into();
    s
}

fn settings(section: SettingsSection) -> AppState {
    let mut s = home();
    s.app_version = "0.2".into();
    s.screen = AppScreen::Settings(section);
    s.connections = Some(Connections {
        agents: vec![
            (SingleClient::Claude, AgentLink::UpToDate),
            (SingleClient::Codex, AgentLink::UpToDate),
            (SingleClient::Agy, AgentLink::NotInstalled),
        ],
        command: CommandLink::UpToDate("/usr/local/bin/kino".into()),
    });
    s.settings.render_cache_used_bytes = 18_000_000_000;
    s.settings.preview_cache_used_bytes = 6_000_000_000;
    s.settings.render_cache_mb = 30_000;
    s.settings.preview_cache_mb = 10_000;
    s.settings.storage_used_label = "24.0 GB".into();
    s.settings.update_status = kino_platform::UpdateStatus::UpToDate;
    s
}

fn recorder() -> AppState {
    let mut s = home();
    let target = |id, is_display, title: &str, subtitle: &str| RecorderTargetOption {
        id,
        is_display,
        title: title.into(),
        subtitle: subtitle.into(),
        main: is_display,
    };
    s.recorder_popover_open = true;
    s.recorder_permission_screen = Some(true);
    s.recorder_target_mode = RecorderTargetMode::Window;
    s.recorder_displays = vec![target(1, true, "Whole screen", "3024 x 1964")];
    s.recorder_windows = vec![
        target(21, false, "godspeed", "godspeed"),
        target(22, false, "Maps", "Maps"),
    ];
    s.recorder_selected_target_id = Some(21);
    s.recorder_system_audio = true;
    s
}

// ---- The editor ----------------------------------------------------------------------------

/// A shot: id, name, length in seconds.
type Shot = (&'static str, &'static str, f64);
/// Words or a move on the timeline: text, start, end.
type Span = (&'static str, f64, f64);

const GODSPEED_SHOTS: [Shot; 12] = [
    ("gs-word", "One word", 5.45),
    ("gs-name", "The name", 8.1),
    ("gs-systems", "Systems", 1.4),
    ("gs-color", "Color", 1.6),
    ("gs-guess", "Guess", 1.4),
    ("gs-rate", "Rate", 1.4),
    ("gs-catch", "Catch up", 2.75),
    ("gs-graph", "Graph", 5.5),
    ("gs-code", "Code", 2.6),
    ("gs-hints", "Hints", 2.9),
    ("gs-carousel", "Carousel", 6.1),
    ("gs-end", "End title", 6.8),
];
const GODSPEED_CAPTIONS: [Span; 6] = [
    ("Guess.", 16.6, 17.9),
    ("Rate.", 18.0, 19.3),
    ("Catch what you missed.", 19.4, 22.0),
    ("A graph of what you know.", 22.6, 27.2),
    ("Real code. Your call.", 27.7, 30.1),
    ("Hints, not answers.", 30.4, 33.0),
];
const GODSPEED_MOVES: [Span; 6] = [
    ("Push in", 16.7, 17.9),
    ("Slow push", 19.5, 21.9),
    ("Orbit in", 22.1, 24.1),
    ("Drift through", 24.2, 27.5),
    ("Type on", 27.7, 29.4),
    ("Slide up", 30.3, 32.9),
];
const COAST_SHOTS: [Shot; 12] = [
    ("cl-dawn", "Dawn", 5.45),
    ("cl-cloud", "Cloud", 8.1),
    ("cl-delta", "Delta", 1.4),
    ("cl-bay", "Bay", 1.6),
    ("cl-city", "City", 1.4),
    ("cl-river", "River", 1.4),
    ("cl-snow", "Snow line", 2.75),
    ("cl-coast", "Coast", 5.5),
    ("cl-borders", "Borders", 2.6),
    ("cl-night", "Night side", 2.9),
    ("cl-orbit", "Orbit", 6.1),
    ("cl-end", "End title", 6.8),
];
const COAST_CAPTIONS: [Span; 4] = [
    ("Then the snow.", 19.4, 22.0),
    ("Everything meets the water.", 22.6, 27.2),
    ("Lines move.", 27.7, 30.1),
    ("Lights stay on.", 30.5, 33.0),
];
const COAST_MOVES: [Span; 5] = [
    ("Pull back", 16.7, 17.9),
    ("Fly over", 19.5, 21.9),
    ("Slow descent", 22.1, 27.5),
    ("Draw line", 27.7, 29.4),
    ("Turn", 30.3, 32.9),
];

fn idle() -> VoiceState {
    VoiceState {
        headline: "Ready when you are.".into(),
        can_undo: true,
        ..Default::default()
    }
}

/// The agent is on step `step` of `total` of the work called `phase` (the steps before it are
/// done, and the panel counts the running one).
fn work(s: &mut AppState, phase: &str, step: usize, total: usize) {
    s.voice.working = true;
    s.voice.headline = phase.into();
    s.voice.work_phase = phase.into();
    s.plan_progress = Some(PlanProgress {
        done: step - 1,
        total,
        current: phase.into(),
        ..Default::default()
    });
}

fn say(s: &mut AppState, is_user: bool, text: &str) {
    let n = s.chat_messages.len();
    s.chat_messages.push(ChatMessage {
        id: format!("m-{n}"),
        sender: if is_user { "You" } else { "Claude Code" }.into(),
        is_user,
        text: text.into(),
        timestamp_label: format!("10:{:02} PM", 15 + n),
        frame_time_secs: None,
        is_frame_note: false,
        work_steps: Vec::new(),
        project_rev: None,
    });
}

/// The film open in the editor, stopped at 0:24.70 with the shot there picked.
fn editor(project_id: &str, shots: &[Shot], captions: &[Span], moves: &[Span]) -> AppState {
    let mut s = AppState::demo_empty_1s();
    s.projects = projects();
    if let Some(open) = s.projects.iter().find(|p| p.id == project_id) {
        s.project = open.clone();
    }
    let total: f64 = shots.iter().map(|shot| shot.2).sum();
    s.settings.selected_agent_app = "Claude Code".into();
    s.voice = idle();
    s.playhead_secs = 24.7;
    s.locked_beats = vec![16.55, 17.95];
    s.scenes = vec![SceneSummary {
        id: "film".into(),
        name: "The film".into(),
        duration_secs: total,
        empty: false,
    }];
    s.storyboard = shots
        .iter()
        .enumerate()
        .map(|(i, (id, title, secs))| StoryboardShot {
            id: (*id).into(),
            index: i + 1,
            title: (*title).into(),
            duration_secs: *secs,
            note: None,
            selected: false,
        })
        .collect();
    select_shot_at_playhead(&mut s);
    let layer = |id: String, name: &str, kind, start, end| TimelineLayer {
        id,
        name: name.into(),
        kind,
        start_secs: start,
        end_secs: end,
        selected: false,
        muted: false,
        active_agent_index: None,
        changed: false,
        frame_box: None,
    };
    s.layers = moves
        .iter()
        .enumerate()
        .map(|(i, (name, a, b))| layer(format!("move-{i}"), name, LayerKind::Effect, *a, *b))
        .collect();
    s.layers
        .push(layer("song".into(), "Song", LayerKind::Audio, 0.0, total));
    s.lanes.captions = captions
        .iter()
        .enumerate()
        .map(|(i, (text, start, end))| LaneBlock {
            start: *start,
            end: *end,
            text: (*text).into(),
            layer_id: format!("caption-{i}"),
        })
        .collect();
    s.lanes.music_ids = vec!["song".into()];
    s.lanes.waves.insert("song".into(), song_wave(total));
    s.lanes.beats = (0..(total * 2.0) as usize)
        .map(|i| 0.05 + i as f64 * 0.5)
        .collect();
    s
}

/// Twelve loudness values a second: a loud hit twice a second that falls away, over a slow swell.
fn song_wave(secs: f64) -> Vec<f32> {
    (0..(secs * 12.0) as usize)
        .map(|i| {
            let t = i as f32 / 12.0;
            let hit = 1.0 - (t * 2.0).fract();
            let swell = 0.55 + 0.25 * (t * 0.37).sin();
            let grain = ((i * 2_654_435 % 97) as f32 / 97.0 - 0.5) * 0.24;
            (swell * (0.45 + 0.55 * hit) + grain).clamp(0.06, 1.0)
        })
        .collect()
}

fn shot_index_at(s: &AppState, secs: f64) -> usize {
    let mut end = 0.0;
    for (i, shot) in s.storyboard.iter().enumerate() {
        end += shot.duration_secs;
        if secs < end {
            return i;
        }
    }
    s.storyboard.len().saturating_sub(1)
}

fn select_shot_at_playhead(s: &mut AppState) {
    let at = shot_index_at(s, s.playhead_secs);
    for (i, shot) in s.storyboard.iter_mut().enumerate() {
        shot.selected = i == at;
    }
}

fn godspeed() -> AppState {
    editor(
        "godspeed-trailer",
        &GODSPEED_SHOTS,
        &GODSPEED_CAPTIONS,
        &GODSPEED_MOVES,
    )
}

fn first_cut_talk(s: &mut AppState) {
    say(s, true, "make me a trailer for godspeed, smooth edits");
    say(s, false, "The first cut is ready. It runs 46 seconds.");
}

fn coastline() -> AppState {
    let mut s = editor(
        "coastline-test",
        &COAST_SHOTS,
        &COAST_CAPTIONS,
        &COAST_MOVES,
    );
    say(&mut s, true, "a slow flight over maps, calm, no voice");
    say(&mut s, false, "The first cut is ready. It runs 46 seconds.");
    s
}

fn first_minute() -> AppState {
    // Six shots of the plan; the last two have nothing in them yet.
    let shots: [Shot; 6] = [
        ("fm-word", "One word", 4.2),
        ("fm-name", "The name", 4.9),
        ("fm-spanish", "Spanish", 3.8),
        ("fm-systems", "Systems", 3.8),
        ("fm-graph", "Graph", 4.9),
        ("fm-code", "Code", 3.0),
    ];
    let mut s = editor("", &shots, &[], &[]);
    s.project = ProjectMeta {
        id: "first-minute".into(),
        title: "Untitled".into(),
        duration_secs: 46.0,
        rev: 5,
        updated_label: "Just now".into(),
        aspect_label: "16:9 1080p".into(),
        ..ProjectMeta::default()
    };
    s.projects.insert(0, s.project.clone());
    s.scenes = shots
        .iter()
        .enumerate()
        .map(|(i, (id, name, secs))| SceneSummary {
            id: (*id).into(),
            name: (*name).into(),
            duration_secs: *secs,
            empty: i >= 4,
        })
        .collect();
    s.layers = vec![TimelineLayer {
        id: "word".into(),
        name: "Remember.".into(),
        kind: LayerKind::Text,
        start_secs: 0.0,
        end_secs: 4.2,
        selected: false,
        muted: false,
        active_agent_index: None,
        changed: false,
        frame_box: None,
    }];
    s.lanes = Default::default();
    s.locked_beats.clear();
    s.playhead_secs = 1.5;
    select_shot_at_playhead(&mut s);
    say(&mut s, true, "make me a trailer for godspeed, smooth edits");
    say(
        &mut s,
        false,
        "I watched your 9 clips and the song. The best moment is the graph, so I'm building up \
         to it.",
    );
    work(&mut s, "Laying out the shots", 4, 12);
    s
}

fn cutting() -> AppState {
    let mut s = godspeed();
    first_cut_talk(&mut s);
    say(
        &mut s,
        true,
        "make the graph land on the beat and hold it longer",
    );
    say(
        &mut s,
        false,
        "I'm moving the graph to the beat at 0:22 and holding it until 0:27. The code shot gets \
         shorter to make room.",
    );
    work(&mut s, "Cutting to the beat", 14, 26);
    s
}

fn mixing() -> AppState {
    let mut s = coastline();
    say(&mut s, true, "bring the waves up when the coast appears");
    say(
        &mut s,
        false,
        "I'm raising the waves at 0:22, when the coast appears. The song gets a little quieter \
         until 0:27.",
    );
    work(&mut s, "Mixing sound", 3, 8);
    s.approval_mode = kino_schema::ApprovalMode::Auto;
    s
}

fn saving() -> AppState {
    let mut s = godspeed();
    first_cut_talk(&mut s);
    say(&mut s, true, "looks good, save it");
    say(
        &mut s,
        false,
        "Saving now. I checked the sound and the cuts first, and found nothing to fix.",
    );
    s.voice.working = true;
    s.voice.headline = "Saving the film".into();
    s.voice.active_render = Some(ActiveRender {
        format_label: "MP4".into(),
        progress_pct: 62,
        eta_label: "about 20 seconds left".into(),
        frames_done: 856,
        frames_total: 1380,
        project_id: s.project.id.clone(),
        path: "/Users/you/Movies/godspeed Trailer.mp4".into(),
        takes_stage: true,
        ..ActiveRender::default()
    });
    s
}

fn team() -> AppState {
    let mut s = godspeed();
    say(
        &mut s,
        true,
        "make the graph land on the beat and hold it longer",
    );
    say(&mut s, false, "Four of us are on it.");
    s.voice.working = true;
    s.voice.headline = "4 agents working".into();
    let team = [
        ("director", "Trimming the graph to 5 seconds", false),
        ("motion", "Drawing the end title", false),
        ("sound", "Finding a hit for 0:22", false),
        ("critic", "Done. Nothing to fix.", true),
    ];
    s.crew = team
        .iter()
        .enumerate()
        .map(|(i, (role, doing, done))| CrewMember {
            id: format!("worker-{}", i + 1),
            index: i + 1,
            status: (*doing).into(),
            working: !done,
            task_summary: (*doing).into(),
            app: "Claude Code".into(),
            role: (*role).into(),
            ..Default::default()
        })
        .collect();
    s.swarm_session = Some(SwarmSession {
        id: "team-1".into(),
        project_id: s.project.id.clone(),
        goal: "make the graph land on the beat and hold it longer".into(),
        created_at: "2026-12-21T22:15:00Z".into(),
        workers: team
            .iter()
            .enumerate()
            .map(|(i, (role, doing, done))| SwarmWorkerState {
                spec: SwarmWorkerSpec {
                    id: format!("worker-{}", i + 1),
                    role: (*role).into(),
                    provider: ProviderKind::ClaudeCode,
                    model: None,
                    effort: None,
                    focus: String::new(),
                },
                agent_name: format!("Agent {}", i + 1),
                status: if *done {
                    SwarmWorkerStatus::Done
                } else {
                    SwarmWorkerStatus::Running
                },
                summary: Some((*doing).into()),
                output: None,
                error: None,
                started_at: Some("2026-12-21T22:15:00Z".into()),
                finished_at: done.then(|| "2026-12-21T22:16:00Z".into()),
            })
            .collect(),
    });
    s
}

/// The agent waits for the person to pick one of `options` (name, detail).
fn ask(s: &mut AppState, kind: DecisionKind, question: &str, options: &[(&str, &str)]) {
    s.stage_mode = StageMode::Decision(kind);
    s.voice.headline = question.into();
    s.decision = Some(DecisionPayload {
        kind,
        question: question.into(),
        context_detail: None,
        options: options
            .iter()
            .zip('A'..='D')
            .map(|((title, detail), letter)| DecisionOption {
                id: format!("opt-{letter}"),
                letter,
                title: (*title).into(),
                detail: (*detail).into(),
                recommended: letter == 'A',
                pick_label: format!("Pick {letter}"),
            })
            .collect(),
        watched_index: 0,
        span_start_secs: None,
        span_end_secs: None,
        note_text: String::new(),
        primary_label: "Pick A".into(),
        secondary_label: None,
        reject_label: Some("Try another".into()),
        target: Default::default(),
    });
}

fn pick() -> AppState {
    let mut s = godspeed();
    s.playhead_secs = 1.5;
    select_shot_at_playhead(&mut s);
    say(&mut s, true, "make me a trailer for godspeed, smooth edits");
    say(
        &mut s,
        false,
        "I made three openings. Hover one to play it on the big picture.",
    );
    ask(
        &mut s,
        DecisionKind::TrySketch,
        "How should the trailer open?",
        &[
            ("One word on black", "The quiet makes the first hit louder."),
            ("The name, out of a web", ""),
            ("Straight into the app", ""),
        ],
    );
    s
}

fn waiting() -> AppState {
    let mut s = godspeed();
    first_cut_talk(&mut s);
    say(
        &mut s,
        true,
        "make the graph land on the beat and hold it longer",
    );
    say(
        &mut s,
        false,
        "Done. The graph lands on the beat at 0:22 and holds until 0:27.",
    );
    ask(
        &mut s,
        DecisionKind::TryQuestion,
        "The song ends 2 seconds too early. What should I do?",
        &[("Let the song ring out", ""), ("Cut the title shorter", "")],
    );
    s
}

// ---- Pictures ------------------------------------------------------------------------------

/// The files given with `--picture`, decoded once. In an editor state they are the shots in
/// order, and the one under the playhead is the stage's frame; in a state with no shots (Home)
/// they are the projects' posters in list order.
#[derive(Clone, Default)]
pub struct FixturePictures {
    files: Vec<(PathBuf, Arc<RenderImage>)>,
}

thread_local! {
    static SHOTS: RefCell<HashMap<String, Arc<RenderImage>>> = RefCell::new(HashMap::new());
    /// The film's shots in order, for `fixture_film_picture`: when each ends (0 to 1) and its id.
    static FILM: RefCell<Vec<(f64, String)>> = const { RefCell::new(Vec::new()) };
}

/// Snapshot runs only: the `--picture` of the shot at `share` (0 to 1) of the film.
pub fn fixture_film_picture(share: f64) -> Option<Arc<RenderImage>> {
    let shot = FILM.with_borrow(|film| {
        let shot = film.iter().find(|(end, _)| share < *end).or(film.last());
        shot.map(|(_, id)| id.clone())
    })?;
    fixture_shot_picture(&shot)
}

/// Snapshot runs only: the picture of the choice at `index`, the `--picture` of that shot.
pub fn fixture_choice_picture(index: usize) -> Option<Arc<RenderImage>> {
    let id = FILM.with_borrow(|film| film.get(index).map(|(_, id)| id.clone()))?;
    fixture_shot_picture(&id)
}

/// Snapshot runs only: the `--picture` of the shot `shot_id`. Always `None` in a normal launch.
pub fn fixture_shot_picture(shot_id: &str) -> Option<Arc<RenderImage>> {
    SHOTS.with(|shots| shots.borrow().get(shot_id).cloned())
}

impl FixturePictures {
    /// Reads the files (jpg, png or webp); the first one that cannot be read is the error.
    pub fn load(paths: &[PathBuf]) -> Result<Self, String> {
        let files = paths
            .iter()
            .map(|path| {
                crate::new_video::decode_poster_image(path)
                    .map(|image| (path.clone(), image))
                    .ok_or_else(|| format!("cannot read the picture {}", path.display()))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { files })
    }

    /// Puts the pictures where the shown state needs them. Does nothing without pictures.
    pub(crate) fn apply(&self, view: &mut KinoWorkspaceView, cx: &mut Context<KinoWorkspaceView>) {
        if self.files.is_empty() {
            return;
        }
        let state = &view.state;
        if state.storyboard.is_empty() {
            for (project, (path, _)) in state.projects.iter().zip(self.files.iter().cycle()) {
                if crate::projects::cached_poster(&project.id).is_none() {
                    crate::projects::store_poster(&project.id, project.rev, Some(path));
                }
            }
            view.show_stage_image(None);
        } else {
            SHOTS.with(|shots| {
                *shots.borrow_mut() = state
                    .storyboard
                    .iter()
                    .zip(&self.files)
                    .map(|(shot, (_, image))| (shot.id.clone(), image.clone()))
                    .collect();
            });
            let whole = state.project.duration_secs.max(0.1);
            let mut end = 0.0;
            FILM.set(
                (state.storyboard.iter())
                    .map(|shot| {
                        end += shot.duration_secs / whole;
                        (end, shot.id.clone())
                    })
                    .collect(),
            );
            let at = shot_index_at(state, state.playhead_secs).min(self.files.len() - 1);
            view.show_stage_image(Some(self.files[at].1.clone()));
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::situation::{Mood, mood_of};

    #[test]
    fn every_fixture_builds_with_clean_words_and_an_unknown_name_is_an_error() {
        for name in DESIGN_FIXTURES.iter().chain(BASE_FIXTURES) {
            let state = fixture(name).expect(name);
            let json = serde_json::to_string(&state).expect("serialize fixture");
            assert!(!json.contains('\u{2014}'), "em dash in {name}");
            assert!(!json.contains(" \u{b7} "), "middle dot in {name}");
        }
        for (name, mood) in [
            ("first-minute", Mood::Draft),
            ("cutting", Mood::Cut),
            ("team", Mood::Team),
            ("mixing", Mood::Mix),
            ("pick", Mood::Pick),
            ("waiting", Mood::Wait),
            ("finished", Mood::Done),
            ("saving", Mood::Save),
            ("problem", Mood::Stop),
            ("playing", Mood::Play),
        ] {
            assert_eq!(mood_of(&fixture(name).expect(name)), mood, "{name}");
        }
        let err = fixture("cuting").expect_err("typo");
        assert!(err.contains("\"cuting\"") && err.contains("cutting"));
        let film = godspeed();
        let secs: f64 = film.storyboard.iter().map(|shot| shot.duration_secs).sum();
        assert!((secs - film.project.duration_secs).abs() < 0.01);
        assert_eq!(film.storyboard[shot_index_at(&film, 24.7)].title, "Graph");
    }
}
