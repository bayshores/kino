//! Main-thread headless Metal render suite for `kino-ui`'s full `KinoWorkspaceView`
//! across Dark & Light themes, Wide / Medium / Narrow breakpoints, Morphing Stage modes,
//! 3-View Drawer tabs, Secondary Screens, and Overlays.

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use kino_ui::{
    AppScreen, AppState, BundledFonts, DecisionKind, DecisionOption, DecisionPayload, DockLayout,
    DrawerTab, FONT_CODE_MONO, FONT_DISPLAY, FONT_MONO, FixturePictures, KinoWorkspaceView,
    MaterialNeed, NeedOption, NoteRow, NoteStatus, NotesView, OverlayState, SettingsSection,
    StageMode, StoppedEdit, ThemeMode, ThemePreference, capture_headless_png,
    capture_workspace_png, capture_workspace_png_with, register_workspace_keybindings,
};

/// A picture this run may delete: several worktrees run this suite at the same time.
fn temp_picture(name: impl AsRef<str>) -> PathBuf {
    std::env::temp_dir().join(format!("{}-{}", std::process::id(), name.as_ref()))
}

fn verify_png(path: &PathBuf, min_w: u32, min_h: u32) -> (u32, u32, u64) {
    let meta = fs::metadata(path).expect("snapshot PNG exists");
    assert!(
        meta.len() > 4_000,
        "expected non-empty PNG at {}",
        path.display()
    );

    let file = fs::File::open(path).expect("open PNG");
    let decoder = png::Decoder::new(std::io::BufReader::new(file));
    let reader = decoder.read_info().expect("decode PNG header");
    let info = reader.info();
    assert!(
        info.width >= min_w && info.height >= min_h,
        "unexpected PNG size {}x{} (expected at least {}x{}) for {}",
        info.width,
        info.height,
        min_w,
        min_h,
        path.display()
    );
    (info.width, info.height, meta.len())
}

/// The open timeline of a video with a voice, captions, music, a sound effect and an agent
/// holding the music.
fn timeline_lanes_state() -> AppState {
    use kino_ui::lanes::{AgentLane, LaneBlock, TimelineLanes};
    use kino_ui::state::{LayerKind, TimelineLayer};
    let mut s = AppState::demo_populated();
    s.timeline_open = true;
    let sound = |id: &str, name: &str, start: f64, end: f64| TimelineLayer {
        id: id.into(),
        name: name.into(),
        kind: LayerKind::Audio,
        start_secs: start,
        end_secs: end,
        selected: false,
        muted: false,
        active_agent_index: None,
        changed: false,
        frame_box: None,
    };
    // Fewer picture layers so every lane fits without scrolling.
    s.layers
        .retain(|l| l.kind == LayerKind::Audio || l.name == "Opening title");
    s.layers.push(sound("l-vo", "Voiceover", 0.4, 15.0));
    s.layers.push(sound("l-whoosh", "Whoosh", 3.9, 4.6));
    let block = |start: f64, end: f64, text: &str, layer: &str| LaneBlock {
        start,
        end,
        text: text.into(),
        layer_id: layer.into(),
    };
    s.lanes = TimelineLanes {
        voice: vec![
            block(0.4, 3.1, "Meet the new Pulse.", "l-vo"),
            block(3.6, 7.8, "Every beat lands where you want it.", "l-vo"),
            block(8.4, 11.9, "Made in an afternoon.", "l-vo"),
            block(12.5, 15.0, "Out today.", "l-vo"),
        ],
        captions: vec![
            block(0.4, 3.1, "MEET THE NEW PULSE", "l-cap"),
            block(3.6, 7.8, "EVERY BEAT LANDS", "l-cap"),
            block(12.5, 15.0, "OUT TODAY", "l-cap"),
        ],
        voice_ids: vec!["l-vo".into()],
        caption_ids: Vec::new(),
        music_ids: vec!["l-audio".into()],
        agents: vec![AgentLane {
            name: "Claude".into(),
            blocks: vec![block(0.0, 18.0, "Music", "l-audio")],
        }],
        // The whoosh's file peaks are kept: its clip draws them (a swell, then a tail).
        waves: [(
            "l-whoosh".to_string(),
            vec![0.1, 0.3, 0.7, 1.0, 0.8, 0.5, 0.3, 0.2, 0.1, 0.05],
        )]
        .into(),
        beats: Vec::new(),
    };
    s
}

fn main() {
    if std::env::var_os("KINO_PEN_PARITY_QA").is_some() {
        run_pen_parity_qa();
        return;
    }
    if std::env::var_os("KINO_QUEUE_STEER_QA").is_some() {
        let keep = std::env::var_os("KINO_KEEP_SNAPSHOT_DIR").map(PathBuf::from);
        multi_prompt_queue_and_steer_renders_cleanly_dark_and_light(keep.as_deref());
        return;
    }
    if let Some(dir) = std::env::var_os("KINO_LETTERING_QA_DIR") {
        kino_ui::lettering::capture_lettering_qa_pngs(&PathBuf::from(dir));
        return;
    }
    if std::env::var_os("KINO_MODEL_SWARM_RECORDER_QA").is_some() {
        capture_model_swarm_recorder_qa_pngs();
        return;
    }
    let keep_dir = std::env::var_os("KINO_KEEP_SNAPSHOT_DIR").map(PathBuf::from);
    if let Some(dir) = &keep_dir {
        fs::create_dir_all(dir).expect("create keep dir");
    }

    // 1. Verify bundled TTF font resolution inside full KinoWorkspaceView.
    let font_check_path = match &keep_dir {
        Some(dir) => dir.join("workspace-font-check.png"),
        None => temp_picture("kino-workspace-font-check.png"),
    };
    let captured_fonts = Arc::new(Mutex::new(None::<BundledFonts>));
    let captured_fonts_clone = Arc::clone(&captured_fonts);
    let (fw, fh) = capture_headless_png(1440.0, 900.0, &font_check_path, move |fonts, cx| {
        register_workspace_keybindings(cx);
        *captured_fonts_clone.lock().expect("lock fonts") = Some(fonts.clone());
        KinoWorkspaceView::new(AppState::demo_populated(), fonts, None, cx)
    })
    .expect("capture workspace font check");
    assert!(fw >= 1440 && fh >= 900);
    let fonts = captured_fonts
        .lock()
        .expect("lock fonts")
        .clone()
        .expect("fonts captured");
    assert_eq!(fonts.display.as_ref(), FONT_DISPLAY);
    assert_eq!(fonts.mono.as_ref(), FONT_MONO);
    assert_eq!(fonts.code_mono.as_ref(), FONT_CODE_MONO);
    if keep_dir.is_none() {
        let _ = fs::remove_file(&font_check_path);
    }

    // 2. Render key workspace states across Dark & Light themes and all 3 breakpoints.
    let scenarios: Vec<(&str, AppState, u32, u32)> = vec![
        ("wide-1440-populated", AppState::demo_populated(), 1440, 900),
        ("timeline-lanes", timeline_lanes_state(), 1440, 900),
        ("wide-1160-empty", AppState::demo_empty_1s(), 1160, 760),
        ("medium-900", AppState::demo_populated(), 900, 700),
        ("narrow-640", AppState::demo_populated(), 640, 900),
        (
            "new-video",
            AppState::demo_new_video(DockLayout::TahoeGlass),
            1280,
            800,
        ),
        (
            "home-vault-open",
            {
                let mut s = AppState::demo_new_video(DockLayout::TahoeGlass);
                s.home_vault_open = true;
                s
            },
            1280,
            800,
        ),
        (
            "stage-redo-popover",
            {
                let mut s = AppState::demo_populated();
                s.redo_popover_open = true;
                s.locked_beats = vec![1.5, 4.2];
                s
            },
            1440,
            900,
        ),
        (
            "new-video-whisper",
            AppState::demo_new_video(DockLayout::WhisperRail),
            1280,
            800,
        ),
        (
            "new-video-cradle",
            {
                let mut s = AppState::demo_new_video(DockLayout::SculptedCradle);
                s.settings.stage_theme_id = "mist-pine".to_string();
                s
            },
            1280,
            800,
        ),
        ("decision-try", AppState::demo_decision_try(), 1280, 800),
        (
            "reference-sound",
            AppState::demo_reference_sound(),
            1280,
            800,
        ),
        (
            "storyboard",
            {
                let mut s = AppState::demo_populated();
                s.stage_mode = StageMode::Storyboard;
                s
            },
            1280,
            800,
        ),
        (
            // An older turn under review: its Revert chip, the frames it looked at, and the
            // layers it changed marked on the timeline.
            "activity-turn-review",
            {
                let mut s = AppState::demo_populated();
                s.drawer_open = true;
                s.drawer_tab = DrawerTab::Activity;
                let mut older = s.activity_turns[0].clone();
                older.id = "turn-2".into();
                older.number = 2;
                older.summary = "Edit 2: added the badge".into();
                older.can_undo = false;
                older.expanded = false;
                older.changed_layer_ids = vec!["l-rig".into()];
                older.after_rev = 12;
                older.looked = vec![kino_ui::state::InspectedFrame {
                    label: "Scene 1".into(),
                    time_secs: 3.0,
                    note: "sheet".into(),
                    scene_id: s.scenes[0].id.clone(),
                }];
                s.activity_turns.push(older);
                s.seen_rev = 13;
                s.layers[1].frame_box = Some([0.1, 0.1, 0.3, 0.2]);
                kino_ui::turn_review::step_review(&mut s, true);
                kino_ui::turn_review::step_review(&mut s, true);
                assert_eq!(s.reviewed_turn.as_deref(), Some("turn-2"));
                assert!(s.layers[1].changed);
                assert_eq!(s.looked_times, [3.0]);
                s
            },
            1440,
            900,
        ),
        (
            // A fixed frame note with its answers, a stopped edit and a material need.
            "drawer-notes-lifecycle",
            {
                let mut s = AppState::demo_populated();
                s.drawer_tab = DrawerTab::Chat;
                s.notes_view = NotesView {
                    notes: vec![NoteRow {
                        id: "N1".into(),
                        message_id: "m-3".into(),
                        status: NoteStatus::Fixed,
                        always: true,
                    }],
                    stopped: vec![StoppedEdit {
                        id: "S1".into(),
                        summary: "delete Logo".into(),
                        agent: "Claude".into(),
                        note_text: Some("keep the logo".into()),
                    }],
                    needs: vec![MaterialNeed {
                        id: "M1".into(),
                        ask: "No shot of the product in use".into(),
                        options: vec![
                            NeedOption {
                                number: 2,
                                label: "Draw the product with shapes".into(),
                                cost: "about 2 minutes".into(),
                                recommended: true,
                            },
                            NeedOption {
                                number: 1,
                                label: "Use the logo instead".into(),
                                cost: "instant".into(),
                                recommended: false,
                            },
                        ],
                        answered: None,
                    }],
                };
                s
            },
            1280,
            800,
        ),
        (
            "drawer-activity",
            {
                let mut s = AppState::demo_populated();
                s.drawer_tab = DrawerTab::Activity;
                s
            },
            1280,
            800,
        ),
        (
            // A filtered log, and the scene chip that two scenes bring.
            "drawer-activity-filter",
            {
                let mut s = AppState::demo_populated();
                s.drawer_tab = DrawerTab::Activity;
                s.activity_filter = "title".to_string();
                let mut outro = s.scenes[0].clone();
                outro.id = "scene-2".to_string();
                outro.name = "Outro".to_string();
                s.scenes.push(outro);
                s.active_scene_index = 1;
                s
            },
            1280,
            800,
        ),
        (
            "workspace-new-empty",
            {
                let mut s = AppState::demo_populated();
                s.layers.clear();
                for scene in &mut s.scenes {
                    scene.empty = true;
                }
                s.voice.headline = "Reading the brief".to_string();
                s.voice.working = true;
                s
            },
            1280,
            800,
        ),
        (
            "stage-material",
            {
                use kino_ui::state::{FoundRef, MediaItem, WorkStep};
                let mut s = AppState::demo_populated();
                s.layers.clear();
                for scene in &mut s.scenes {
                    scene.empty = true;
                }
                s.voice.working = true;
                s.studying.found = vec![
                    FoundRef {
                        id: "r1".into(),
                        title: "Night drive lyric edit".into(),
                        maker: "Studio Nine".into(),
                        length_label: "0:42".into(),
                        ..Default::default()
                    },
                    FoundRef {
                        id: "r2".into(),
                        title: "Type on beat promo".into(),
                        maker: "Hollow".into(),
                        length_label: "0:30".into(),
                        ..Default::default()
                    },
                ];
                s.media = vec![
                    MediaItem {
                        id: "m1".into(),
                        name: "scorned.mp3".into(),
                        kind_label: "Audio".into(),
                        duration_label: "2:48".into(),
                        size_label: "4 MB".into(),
                    },
                    MediaItem {
                        id: "m2".into(),
                        name: "city-rain.mp4".into(),
                        kind_label: "Video".into(),
                        duration_label: "0:12".into(),
                        size_label: "22 MB".into(),
                    },
                ];
                s.live_steps = vec![WorkStep {
                    summary: "Finding the beats".into(),
                    detail: "beats of scorned for the cuts".into(),
                    done: false,
                    ..Default::default()
                }];
                s
            },
            1280,
            800,
        ),
        (
            "screen-projects",
            {
                let mut s = AppState::demo_populated();
                s.screen = AppScreen::Projects;
                s
            },
            1280,
            800,
        ),
        (
            "tool-browser",
            {
                let mut s = AppState::demo_populated();
                s.tools_open = true;
                s.chat_tools = vec!["3d".to_string(), "chart".to_string()];
                s
            },
            1440,
            900,
        ),
        (
            "screen-settings",
            {
                let mut s = AppState::demo_populated();
                s.screen = AppScreen::Settings(SettingsSection::General);
                s
            },
            1280,
            800,
        ),
        (
            "settings-ask-first",
            {
                let mut s = AppState::demo_populated();
                s.screen = AppScreen::Settings(SettingsSection::AskFirst);
                s
            },
            1280,
            800,
        ),
        (
            "settings-advanced",
            {
                let mut s = AppState::demo_populated();
                s.screen = AppScreen::Settings(SettingsSection::Performance);
                s.settings.render_cache_used_bytes = 248_000_000;
                s.settings.preview_cache_used_bytes = 94_000_000;
                s.settings.frame_cache_used_bytes = 42_000_000;
                s
            },
            1280,
            800,
        ),
        (
            "overlay-palette",
            {
                let mut s = AppState::demo_populated();
                s.overlay = OverlayState::Palette {
                    query: String::new(),
                };
                s
            },
            1280,
            800,
        ),
        (
            "overlay-share",
            {
                let mut s = AppState::demo_populated();
                s.overlay = OverlayState::Share;
                s.share_last_created_url = Some("http://127.0.0.1:4317/s/review-demo".to_string());
                s
            },
            1280,
            800,
        ),
    ];

    // 3. Extended coverage across all remaining Settings sections,
    //    Overlays, and Decision kinds (single alternating theme by default to stay fast;
    //    set KINO_FULL_MATRIX=1 to render every extended scenario in both Dark & Light).
    let full_matrix = std::env::var_os("KINO_FULL_MATRIX").is_some();
    let extended_scenarios: Vec<(&str, AppState, u32, u32, ThemeMode)> = vec![
        (
            // A running render on the stage.
            "stage-render-running",
            {
                let mut s = AppState::demo_populated();
                s.voice.active_render = Some(kino_ui::state::ActiveRender {
                    format_label: "MP4 1080p".to_string(),
                    progress_pct: 42,
                    eta_label: "about 10 seconds left".to_string(),
                    takes_stage: true,
                    ..Default::default()
                });
                s
            },
            1280,
            800,
            ThemeMode::Dark,
        ),
        (
            // The card a finished render leaves: open, show in Finder, length and size.
            "stage-render-done",
            {
                let mut s = AppState::demo_populated();
                s.render_done = Some(kino_ui::state::RenderDoneCard::new(
                    "/tmp/kino-no-such-render/launch-final.mp4".to_string(),
                    Some(4_200_000),
                    Some(12.0),
                ));
                s
            },
            1280,
            800,
            ThemeMode::Light,
        ),
        (
            // A saved note pinned on the frame, a new spot clicked for the next note, and the
            // person's good and bad marks on the scrub bar.
            "stage-pinned-notes",
            {
                let mut s = AppState::demo_populated();
                s.stage_notes = vec![kino_ui::state::PinnedStageNote {
                    id: "N1".into(),
                    time_secs: s.playhead_secs,
                    x_norm: 0.62,
                    y_norm: 0.3,
                    w_norm: None,
                    h_norm: None,
                    layer_name: None,
                    text: "Move the logo up".into(),
                    status: "open".into(),
                    urgent: false,
                }];
                s.pointed_spot = Some((0.25, 0.7));
                let mark = |id: &str, t: f64, kind| kino_ui::state::ReactionMark {
                    id: id.into(),
                    time_secs: t,
                    end_secs: None,
                    kind,
                    scene_id: String::new(),
                };
                let dur = s.project.duration_secs;
                s.reactions = vec![
                    mark("R1", dur * 0.2, kino_ui::state::ReactionKind::Good),
                    mark("R2", dur * 0.7, kino_ui::state::ReactionKind::Bad),
                ];
                s.drawer_tab = DrawerTab::Chat;
                s
            },
            1280,
            800,
            ThemeMode::Dark,
        ),
        (
            // The agent mid-turn: plan step, eight calls (two folded), a failed check, the running
            // look; an earlier reply's steps opened from their chip.
            "drawer-live-steps",
            {
                let mut s = AppState::demo_populated();
                s.drawer_tab = DrawerTab::Chat;
                s.voice.working = true;
                s.plan_progress = Some(kino_ui::state::PlanProgress {
                    done: 1,
                    total: 5,
                    current: "Find the song".into(),
                    awaiting_approval: false,
                    steps: vec![
                        kino_ui::state::PlanStepItem {
                            text: "Read the brief and study references".into(),
                            done: true,
                        },
                        kino_ui::state::PlanStepItem {
                            text: "Find the song".into(),
                            done: false,
                        },
                        kino_ui::state::PlanStepItem {
                            text: "Build Act 1 opening cut".into(),
                            done: false,
                        },
                        kino_ui::state::PlanStepItem {
                            text: "Mix audio and sound effects".into(),
                            done: false,
                        },
                        kino_ui::state::PlanStepItem {
                            text: "Inspect frames and export final MP4".into(),
                            done: false,
                        },
                    ],
                });
                let step = |summary: &str, detail: &str, result: &str, failed: bool| {
                    kino_ui::state::WorkStep {
                        summary: summary.into(),
                        done: true,
                        detail: detail.into(),
                        result: result.into(),
                        failed,
                        ..Default::default()
                    }
                };
                s.live_steps = vec![
                    step("Reading the video", "start the trailer", "", false),
                    step("Writing the plan", "five steps", "", false),
                    step("Looking up moves", "reference trailers", "", false),
                    step(
                        "Setting up the project",
                        "import the song",
                        "Scorned.m4a",
                        false,
                    ),
                    step(
                        "Editing",
                        "cut the intro to the drop",
                        "6 changes, 4 new",
                        false,
                    ),
                    step(
                        "Checking the video",
                        "before the first look",
                        "2 errors",
                        true,
                    ),
                    step("Editing", "fix the title overlap", "2 changes", false),
                    kino_ui::state::WorkStep {
                        summary: "Looking at frames".into(),
                        detail: "see the first 8 seconds against the beat".into(),
                        ..Default::default()
                    },
                ];
                s.open_steps.insert("m-2".into());
                s
            },
            1280,
            800,
            ThemeMode::Dark,
        ),
        (
            // Brand-new project while the agent works: the stage desk shows what it opens (the
            // newest, a search of guarded folders, in front) and the chat says what each call
            // touched.
            "stage-startup-working",
            AppState::demo_agent_working(true),
            1280,
            800,
            ThemeMode::Dark,
        ),
        (
            "stage-startup-working-light",
            AppState::demo_agent_working(false),
            1280,
            800,
            ThemeMode::Light,
        ),
        (
            "slate-draft-plan-dark",
            {
                let mut s = AppState::demo_agent_working(true);
                s.timeline_open = true;
                s.project.duration_secs = 46.6;
                s.scenes = vec![kino_ui::state::SceneSummary {
                    id: "s1".into(),
                    name: "Scene 1".into(),
                    duration_secs: 46.6,
                    empty: true,
                }];
                s.plan_progress = Some(kino_ui::state::PlanProgress {
                    done: 0,
                    total: 6,
                    current: "Research top launch trailers & inspect godspeed captures".into(),
                    awaiting_approval: true,
                    steps: vec![
                        kino_ui::state::PlanStepItem {
                            text: "Research top launch trailers & inspect real app captures".into(),
                            done: false,
                        },
                        kino_ui::state::PlanStepItem {
                            text: "Draft 46s trailer audio master & SFX plan".into(),
                            done: false,
                        },
                        kino_ui::state::PlanStepItem {
                            text: "Import assets, fonts, footage & lock direction".into(),
                            done: false,
                        },
                        kino_ui::state::PlanStepItem {
                            text: "Build 3D scenes & kinetic type synced to the song".into(),
                            done: false,
                        },
                        kino_ui::state::PlanStepItem {
                            text: "Color grade, check & frame-by-frame review".into(),
                            done: false,
                        },
                        kino_ui::state::PlanStepItem {
                            text: "Render 1080p60 final MP4 & verify sync".into(),
                            done: false,
                        },
                    ],
                });
                s.studying.saved = vec![
                    kino_ui::state::SavedRefView {
                        id: "ref-1".into(),
                        title: "05-raycast-new.mp4".into(),
                        take: "extreme close-up dark glass UI, slow push per shot".into(),
                        strip_path: None,
                        studied: true,
                    },
                    kino_ui::state::SavedRefView {
                        id: "ref-2".into(),
                        title: "02-linear-launch.mp4".into(),
                        take: "3D tilted dark UI drifting on pure black, clean depth".into(),
                        strip_path: None,
                        studied: true,
                    },
                    kino_ui::state::SavedRefView {
                        id: "ref-3".into(),
                        title: "08-kinetic-cut.mp4".into(),
                        take: "cursor leading the eye, crisp rhythmic cuts on hits".into(),
                        strip_path: None,
                        studied: true,
                    },
                ];
                s.live_steps = vec![
                    kino_ui::state::WorkStep {
                        summary: "Running a command".into(),
                        done: true,
                        detail: "Inspect catalog fonts".into(),
                        target: "/usr/bin/python3 -c 'import json'".into(),
                        ..Default::default()
                    },
                    kino_ui::state::WorkStep {
                        summary: "Running a command".into(),
                        done: true,
                        detail: "Check font availability".into(),
                        target: "/usr/bin/python3 -c 'print(1)'".into(),
                        ..Default::default()
                    },
                    kino_ui::state::WorkStep {
                        summary: "Running a command".into(),
                        done: true,
                        detail: "Create clip preview sheets".into(),
                        target: "mkdir -p /tmp/clipcheck && ls".into(),
                        ..Default::default()
                    },
                    kino_ui::state::WorkStep {
                        summary: "Editing".into(),
                        done: true,
                        detail: "Set 46.6s 1080p60 scene".into(),
                        result: "3 changes".into(),
                        ..Default::default()
                    },
                    kino_ui::state::WorkStep {
                        summary: "Writing the plan".into(),
                        done: false,
                        detail: "Waiting for plan approval".into(),
                        ..Default::default()
                    },
                ];
                s
            },
            1280,
            800,
            ThemeMode::Dark,
        ),
        (
            "slate-draft-plan-light",
            {
                let mut s = AppState::demo_agent_working(false);
                s.timeline_open = true;
                s.project.duration_secs = 46.6;
                s.scenes = vec![kino_ui::state::SceneSummary {
                    id: "s1".into(),
                    name: "Scene 1".into(),
                    duration_secs: 46.6,
                    empty: true,
                }];
                s.plan_progress = Some(kino_ui::state::PlanProgress {
                    done: 0,
                    total: 6,
                    current: "Research top launch trailers & inspect godspeed captures".into(),
                    awaiting_approval: true,
                    steps: vec![
                        kino_ui::state::PlanStepItem {
                            text: "Research top launch trailers & inspect real app captures".into(),
                            done: false,
                        },
                        kino_ui::state::PlanStepItem {
                            text: "Draft 46s trailer audio master & SFX plan".into(),
                            done: false,
                        },
                        kino_ui::state::PlanStepItem {
                            text: "Import assets, fonts, footage & lock direction".into(),
                            done: false,
                        },
                        kino_ui::state::PlanStepItem {
                            text: "Build 3D scenes & kinetic type synced to the song".into(),
                            done: false,
                        },
                        kino_ui::state::PlanStepItem {
                            text: "Color grade, check & frame-by-frame review".into(),
                            done: false,
                        },
                        kino_ui::state::PlanStepItem {
                            text: "Render 1080p60 final MP4 & verify sync".into(),
                            done: false,
                        },
                    ],
                });
                s.studying.saved = vec![
                    kino_ui::state::SavedRefView {
                        id: "ref-1".into(),
                        title: "05-raycast-new.mp4".into(),
                        take: "extreme close-up dark glass UI, slow push per shot".into(),
                        strip_path: None,
                        studied: true,
                    },
                    kino_ui::state::SavedRefView {
                        id: "ref-2".into(),
                        title: "02-linear-launch.mp4".into(),
                        take: "3D tilted dark UI drifting on pure black, clean depth".into(),
                        strip_path: None,
                        studied: true,
                    },
                ];
                s.live_steps = vec![
                    kino_ui::state::WorkStep {
                        summary: "Running a command".into(),
                        done: true,
                        detail: "Inspect catalog fonts".into(),
                        target: "/usr/bin/python3 -c 'import json'".into(),
                        ..Default::default()
                    },
                    kino_ui::state::WorkStep {
                        summary: "Running a command".into(),
                        done: true,
                        detail: "Create clip preview sheets".into(),
                        target: "mkdir -p /tmp/clipcheck && ls".into(),
                        ..Default::default()
                    },
                    kino_ui::state::WorkStep {
                        summary: "Editing".into(),
                        done: true,
                        detail: "Set 46.6s 1080p60 scene".into(),
                        result: "3 changes".into(),
                        ..Default::default()
                    },
                ];
                s
            },
            1280,
            800,
            ThemeMode::Light,
        ),
        (
            // A range pointed at on the timeline, and the note box about it.
            "timeline-pointed-range",
            {
                let mut s = AppState::demo_populated();
                s.timeline_open = true;
                s.pointed_range = Some((2.1, 3.4));
                s.drawer_tab = DrawerTab::Chat;
                s
            },
            1280,
            800,
            ThemeMode::Dark,
        ),
        (
            // Videos an agent filed in a folder sit together under its name.
            "screen-projects-folders",
            {
                let mut s = AppState::demo_populated();
                s.screen = AppScreen::Projects;
                s.folders = vec!["Launch videos".to_string()];
                let mut teaser = s.projects[0].clone();
                teaser.id = "teaser".to_string();
                teaser.title = "Teaser".to_string();
                teaser.folder = Some("Launch videos".to_string());
                s.projects.push(teaser);
                let mut loose = s.projects[0].clone();
                loose.id = "loose".to_string();
                loose.title = "Loose cut".to_string();
                s.projects.push(loose);
                s.projects[0].folder = Some("Launch videos".to_string());
                s
            },
            1280,
            800,
            ThemeMode::Light,
        ),
        (
            "settings-agents",
            {
                let mut s = AppState::demo_populated();
                s.screen = AppScreen::Settings(SettingsSection::Agents);
                s
            },
            1280,
            800,
            ThemeMode::Light,
        ),
        (
            // A missing media tool shows the install row.
            "settings-video",
            {
                let mut s = AppState::demo_populated();
                s.screen = AppScreen::Settings(SettingsSection::Video);
                s.settings.gifski_ok = false;
                s
            },
            1280,
            800,
            ThemeMode::Dark,
        ),
        (
            "settings-agents",
            {
                use kino_agent::connections::{AgentLink, CommandLink, Connections};
                use kino_agent::setup::SingleClient;
                let mut s = AppState::demo_populated();
                s.screen = AppScreen::Settings(SettingsSection::Agents);
                s.connections = Some(Connections {
                    agents: vec![
                        (SingleClient::Claude, AgentLink::UpToDate),
                        (
                            SingleClient::Codex,
                            AgentLink::NeedsUpdate {
                                why: "Uses another copy of kino.".to_string(),
                                remind: false,
                            },
                        ),
                        (SingleClient::Agy, AgentLink::NotInstalled),
                    ],
                    command: CommandLink::NotInstalled,
                });
                s
            },
            1280,
            800,
            ThemeMode::Dark,
        ),
        (
            // All of General, tall enough for notifications (not allowed yet) and a ready update.
            "settings-general-end",
            {
                let mut s = AppState::demo_populated();
                s.screen = AppScreen::Settings(SettingsSection::General);
                s.settings.update_ready_version = Some("0.10.0".to_string());
                s.settings.notify_permission = kino_ui::state::NotifyState::Denied;
                s
            },
            1280,
            2200,
            ThemeMode::Light,
        ),
        (
            // The launch notice after a crash, with "Show log".
            "crash-notice",
            {
                let mut s = AppState::demo_populated();
                s.crash_log = Some(PathBuf::from("/tmp/kino-logs/crash-1.log"));
                s
            },
            1280,
            800,
            ThemeMode::Dark,
        ),
        (
            "overlay-shortcuts",
            {
                let mut s = AppState::demo_populated();
                s.overlay = OverlayState::Shortcuts;
                s
            },
            1280,
            800,
            ThemeMode::Dark,
        ),
        (
            "overlay-project-switcher",
            {
                let mut s = AppState::demo_populated();
                s.overlay = OverlayState::ProjectSwitcher;
                s
            },
            1280,
            800,
            ThemeMode::Light,
        ),
        (
            "overlay-render-menu",
            {
                let mut s = AppState::demo_populated();
                s.overlay = OverlayState::RenderMenu;
                s
            },
            1280,
            800,
            ThemeMode::Dark,
        ),
        (
            "settings-agents-agy-disconnected",
            {
                use kino_agent::connections::{AgentLink, CommandLink, Connections};
                use kino_agent::setup::SingleClient;
                let mut s = AppState::demo_populated();
                s.screen = AppScreen::Settings(SettingsSection::Agents);
                s.connections = Some(Connections {
                    agents: vec![
                        (SingleClient::Claude, AgentLink::UpToDate),
                        (SingleClient::Codex, AgentLink::UpToDate),
                        (SingleClient::Agy, AgentLink::NotConnected),
                    ],
                    command: CommandLink::UpToDate(std::path::PathBuf::from("/usr/local/bin/kino")),
                });
                s
            },
            1280,
            800,
            ThemeMode::Dark,
        ),
        (
            "stage-working-stop",
            {
                let mut s = AppState::demo_populated();
                s.voice.working = true;
                s.voice.headline = "Tightening the opening cut...".to_string();
                s.drawer_open = true;
                s.drawer_tab = DrawerTab::Chat;
                s
            },
            1280,
            800,
            ThemeMode::Dark,
        ),
        (
            "chat-rewind-list",
            {
                let mut s = AppState::demo_populated();
                s.project.rev = 5;
                s.drawer_open = true;
                s.drawer_tab = DrawerTab::Chat;
                s.overlay = OverlayState::Rewind {
                    target_message_id: None,
                    selected: 0,
                    direct: false,
                };
                s
            },
            1280,
            800,
            ThemeMode::Dark,
        ),
        (
            "chat-rewind-scope",
            {
                let mut s = AppState::demo_populated();
                s.project.rev = 5;
                s.drawer_open = true;
                s.drawer_tab = DrawerTab::Chat;
                s.overlay = OverlayState::Rewind {
                    target_message_id: Some("m-1".to_string()),
                    selected: 0,
                    direct: false,
                };
                s
            },
            1280,
            800,
            ThemeMode::Dark,
        ),
        (
            "chat-rewind-scope-light",
            {
                let mut s = AppState::demo_populated();
                s.project.rev = 5;
                s.drawer_open = true;
                s.drawer_tab = DrawerTab::Chat;
                s.overlay = OverlayState::Rewind {
                    target_message_id: Some("m-1".to_string()),
                    selected: 0,
                    direct: false,
                };
                s
            },
            1280,
            800,
            ThemeMode::Light,
        ),
        (
            "overlay-confirm",
            {
                let mut s = AppState::demo_populated();
                s.overlay = OverlayState::Confirm {
                    title: "Delete scene?".to_string(),
                    detail: "This removes the selected scene from the timeline.".to_string(),
                    confirm_label: "Delete".to_string(),
                    action_id: "delete-scene".to_string(),
                };
                s
            },
            1280,
            800,
            ThemeMode::Light,
        ),
        (
            "overlay-drop-target",
            {
                let mut s = AppState::demo_populated();
                s.overlay = OverlayState::DropTarget;
                s
            },
            1280,
            800,
            ThemeMode::Dark,
        ),
        (
            "decision-stop",
            {
                let mut s = AppState::demo_populated();
                s.stage_mode = StageMode::Decision(DecisionKind::Stop);
                s.decision = Some(DecisionPayload {
                    kind: DecisionKind::Stop,
                    target: Default::default(),
                    question: "Storyboard: 14 shots, 0:30".to_string(),
                    context_detail: Some(
                        "Bans I guessed (which are yours?): never: no glow".to_string(),
                    ),
                    options: Vec::new(),
                    watched_index: 0,
                    span_start_secs: Some(0.0),
                    span_end_secs: Some(18.0),
                    note_text: String::new(),
                    primary_label: "Approve".to_string(),
                    secondary_label: Some("Approve with note".to_string()),
                    reject_label: Some("Redo".to_string()),
                });
                s
            },
            1280,
            800,
            ThemeMode::Dark,
        ),
        (
            "decision-approval",
            {
                let mut s = AppState::demo_populated();
                s.stage_mode = StageMode::Decision(DecisionKind::Approval);
                s.decision = Some(DecisionPayload {
                    kind: DecisionKind::Approval,
                    target: Default::default(),
                    question: "Allow a final MP4 of godspeed Trailer at rev 42 (1380 frames, \
                               over 600)?"
                        .to_string(),
                    context_detail: None,
                    options: Vec::new(),
                    watched_index: 0,
                    span_start_secs: None,
                    span_end_secs: None,
                    note_text: String::new(),
                    primary_label: "Allow".to_string(),
                    secondary_label: Some("Always allow".to_string()),
                    reject_label: Some("Deny".to_string()),
                });
                s
            },
            1280,
            800,
            ThemeMode::Light,
        ),
        (
            "decision-judge",
            {
                let mut s = AppState::demo_populated();
                s.stage_mode = StageMode::Decision(DecisionKind::Judge);
                s.decision = Some(DecisionPayload {
                    kind: DecisionKind::Judge,
                    target: Default::default(),
                    question: "Which timing cut hits the beat better?".to_string(),
                    context_detail: Some("Blind A/B comparison across 0:00 to 0:04.".to_string()),
                    options: vec![
                        DecisionOption {
                            id: "judge-a".to_string(),
                            letter: 'A',
                            title: "Take 1".to_string(),
                            detail: "Tighter snare entrance.".to_string(),
                            recommended: false,
                            pick_label: "Pick 1".to_string(),
                        },
                        DecisionOption {
                            id: "judge-b".to_string(),
                            letter: 'B',
                            title: "Take 2".to_string(),
                            detail: "Slower reveal ease.".to_string(),
                            recommended: false,
                            pick_label: "Pick 2".to_string(),
                        },
                    ],
                    watched_index: 0,
                    span_start_secs: Some(0.0),
                    span_end_secs: Some(4.0),
                    note_text: String::new(),
                    primary_label: "Pick 1".to_string(),
                    secondary_label: Some("Pick 2".to_string()),
                    reject_label: Some("Same".to_string()),
                });
                s
            },
            1280,
            800,
            ThemeMode::Dark,
        ),
        (
            // One agent: its app, what it does and its latest calls; then what it studies (a
            // saved reference's frame strip and take, and this turn's finds).
            "drawer-activity-solo-studying",
            {
                use kino_ui::state::{FoundRef, SavedRefView, StudyingView};
                let strip = temp_picture("kino-p7-studying-strip.jpg");
                let picture = image::RgbImage::from_fn(1440, 135, |x, y| {
                    let frame = (x / 240) as u8;
                    image::Rgb([40 + frame * 30, 60 + (y as u8 / 3), 160 - frame * 18])
                });
                picture.save(&strip).expect("write strip");
                let mut s = AppState::demo_populated();
                s.drawer_open = true;
                s.drawer_tab = DrawerTab::Activity;
                s.crew.truncate(1);
                s.crew[0].recent[2].ok = false;
                s.studying = StudyingView {
                    found: vec![
                        FoundRef {
                            id: "yt:a".into(),
                            title: "Phone launch film".into(),
                            maker: "Studio".into(),
                            length_label: "0:31".into(),
                            ..FoundRef::default()
                        },
                        FoundRef {
                            id: "yt:b".into(),
                            title: "Watch reveal".into(),
                            maker: String::new(),
                            length_label: "0:12".into(),
                            ..FoundRef::default()
                        },
                        // Found sound effects: one marked use, one not marked yet.
                        FoundRef {
                            id: "yt:c".into(),
                            title: "Whoosh".into(),
                            length_label: "0:02".into(),
                            sound: true,
                            taste: Some(true),
                            ..FoundRef::default()
                        },
                        FoundRef {
                            id: "yt:d".into(),
                            title: "Paper swish".into(),
                            length_label: "0:01".into(),
                            sound: true,
                            ..FoundRef::default()
                        },
                    ],
                    saved: vec![SavedRefView {
                        id: "file:x".into(),
                        title: "Two shots".into(),
                        take: "pacing: one hard cut at the middle".into(),
                        strip_path: Some(strip.display().to_string()),
                        studied: true,
                    }],
                };
                s
            },
            1280,
            800,
            ThemeMode::Dark,
        ),
        (
            "chat-markdown",
            {
                use kino_ui::ChatMessage;
                let mut s = AppState::demo_populated();
                s.crew.clear();
                s.drawer_open = true;
                s.drawer_tab = DrawerTab::Chat;
                s.chat_messages = vec![
                    ChatMessage {
                        id: "md-u1".to_string(),
                        sender: "You".to_string(),
                        is_user: true,
                        text: "> Check the final export levels\n\nExport a 1080p draft and summarize the stems.".to_string(),
                        timestamp_label: "02:04".to_string(),
                        frame_time_secs: None,
                        is_frame_note: false,
                        work_steps: Vec::new(),
                        project_rev: Some(4),
                    },
                    ChatMessage {
                        id: "md-a1".to_string(),
                        sender: "Agent".to_string(),
                        is_user: false,
                        text: "\
### Output file
- **Video:** [out.mp4](file:///Users/seane/Library/Application%20Support/kino/data/agent/chat/2ea4a0eba404/work/out.mp4) (1920×1080, 30 fps, `H.264 High` at 20.1 Mbps)
- **Measured audio:** `-11.3 LUFS` integrated, `-1.3 dBTP` true peak

### What is inside (built by [build_audio.py](file:///Users/seane/work/scripts/build_audio.py) and [render_plates.py](file:///Users/seane/work/scripts/render_plates.py))
1. Audio mix (*4 live stems* in kino): Scorned cut
2. Visual plates rendered at `60 fps`

| Stem | Level |
| :--- | ---: |
| Music | `-12.0 dB` |
| SFX | `-6.5 dB` |

```sh
ffmpeg -i out.mp4 -af ebur128 -f null -
```"
                        .to_string(),
                        timestamp_label: "02:06".to_string(),
                        frame_time_secs: None,
                        is_frame_note: false,
                        work_steps: Vec::new(),
                        project_rev: None,
                    },
                ];
                s
            },
            1440,
            900,
            ThemeMode::Dark,
        ),
    ];

    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let mode_tag = mode.label().to_ascii_lowercase();
        for (name, base_state, w, h) in &scenarios {
            let mut state = base_state.clone();
            state.settings.theme_mode = mode;
            state.settings.theme_preference = match mode {
                ThemeMode::Dark => ThemePreference::Dark,
                ThemeMode::Light => ThemePreference::Light,
            };

            let filename = format!("kino-p7-{name}-{mode_tag}.png");
            let out_path = match &keep_dir {
                Some(dir) => dir.join(&filename),
                None => temp_picture(&filename),
            };

            capture_workspace_png(state, *w, *h, &out_path).expect("capture_workspace_png");
            let (pw, ph, bytes) = verify_png(&out_path, *w, *h);
            println!("headless_render [{name} / {mode_tag}]: {pw}x{ph} ({bytes} bytes)");

            if keep_dir.is_none() {
                let _ = fs::remove_file(&out_path);
            }
        }
    }

    for (name, base_state, w, h, default_mode) in &extended_scenarios {
        let modes: Vec<ThemeMode> = if full_matrix {
            vec![ThemeMode::Dark, ThemeMode::Light]
        } else {
            vec![*default_mode]
        };
        for mode in modes {
            let mode_tag = mode.label().to_ascii_lowercase();
            let mut state = base_state.clone();
            state.settings.theme_mode = mode;
            state.settings.theme_preference = match mode {
                ThemeMode::Dark => ThemePreference::Dark,
                ThemeMode::Light => ThemePreference::Light,
            };

            let filename = format!("kino-p7-{name}-{mode_tag}.png");
            let out_path = match &keep_dir {
                Some(dir) => dir.join(&filename),
                None => temp_picture(&filename),
            };

            capture_workspace_png(state, *w, *h, &out_path).expect("capture_workspace_png");
            let (pw, ph, bytes) = verify_png(&out_path, *w, *h);
            println!("headless_render [{name} / {mode_tag}]: {pw}x{ph} ({bytes} bytes)");

            if keep_dir.is_none() {
                let _ = fs::remove_file(&out_path);
            }
        }
    }
    let _ = fs::remove_file(temp_picture("kino-p7-studying-strip.jpg"));

    steady_menus();
    every_screen_has_no_redundant_controls();
    multi_prompt_queue_and_steer_renders_cleanly_dark_and_light(keep_dir.as_deref());
    // Last: its film picture stays for every video drawn after it.
    a_film_that_plays_large_is_drawn(keep_dir.as_deref());
}

/// The large stage shows the film itself in both themes, not only the dark room around it.
fn a_film_that_plays_large_is_drawn(keep_dir: Option<&std::path::Path>) {
    let film_path = temp_picture("kino-p7-film.png");
    image::RgbImage::from_pixel(320, 180, image::Rgb([200, 60, 40]))
        .save(&film_path)
        .expect("write the film picture");
    let film = FixturePictures::load(std::slice::from_ref(&film_path)).expect("film picture");
    for (mode, preference) in [
        (ThemeMode::Dark, ThemePreference::Dark),
        (ThemeMode::Light, ThemePreference::Light),
    ] {
        let mut state = AppState::demo_populated();
        state.stage_maximized = true;
        state.settings.theme_mode = mode;
        state.settings.theme_preference = preference;
        let name = format!(
            "kino-p7-stage-zoomed-{}.png",
            mode.label().to_ascii_lowercase()
        );
        let path = keep_dir.map_or_else(|| temp_picture(&name), |dir| dir.join(&name));
        capture_workspace_png_with(state, 1280, 800, &path, film.clone()).expect("capture");
        let drawn = image::open(&path).expect("open capture").to_rgb8();
        let middle = drawn.get_pixel(drawn.width() / 2, drawn.height() / 2).0;
        let far = middle
            .iter()
            .zip([200u8, 60, 40])
            .any(|(a, b)| a.abs_diff(b) > 12);
        assert!(!far, "{name}: the middle shows {middle:?}, not the film");
        if keep_dir.is_none() {
            let _ = fs::remove_file(&path);
        }
    }
    let _ = fs::remove_file(film_path);
}

/// The Home menus keep one place and size whatever the pointer rests on or picks (AGENTS.md,
/// "UI stays put"): each is drawn in every state and its box must not move by half a pixel.
fn steady_menus() {
    use kino_ui::NewVideoPopover;
    use kino_ui::state::{AgentModelChoice, AgentModelList};

    let list = |models: usize, efforts: &[&str]| AgentModelList {
        models: (0..models)
            .map(|n| AgentModelChoice {
                id: format!("model-{n}"),
                name: format!("Model number {n}"),
                efforts: efforts.iter().map(|e| e.to_string()).collect(),
                watches_video: n % 2 == 1,
            })
            .collect(),
        default_efforts: efforts.iter().map(|e| e.to_string()).collect(),
    };
    let mut base = AppState::demo_new_video(DockLayout::TahoeGlass);
    base.agent_model_lists = [
        (
            "claude-code",
            list(4, &["low", "medium", "high", "xhigh", "max"]),
        ),
        (
            "codex",
            list(
                6,
                &["none", "minimal", "low", "medium", "high", "xhigh", "max"],
            ),
        ),
        ("agy", list(5, &[])),
    ]
    .into_iter()
    .map(|(k, l)| (k.to_string(), l))
    .collect();

    let apps = ["Auto", "Claude Code", "Codex", "Antigravity"];
    let mut cases: Vec<(NewVideoPopover, String, AppState)> = Vec::new();
    for selected in apps {
        for shown in apps {
            let mut s = base.clone();
            s.new_video_popover = NewVideoPopover::Agent;
            s.settings.selected_agent_app = selected.to_string();
            s.new_video_model_app = Some(shown.to_string());
            cases.push((NewVideoPopover::Agent, format!("{selected} / {shown}"), s));
        }
    }
    for aspect in ["16:9", "9:16", "1:1", "4:5"] {
        for resolution in ["720p", "1080p", "4K"] {
            let mut s = base.clone();
            s.new_video_popover = NewVideoPopover::Format;
            s.new_video_aspect = aspect.to_string();
            s.new_video_resolution = resolution.to_string();
            cases.push((NewVideoPopover::Format, format!("{aspect} {resolution}"), s));
        }
    }
    for fps in [24, 25, 30, 50, 60] {
        let mut s = base.clone();
        s.new_video_popover = NewVideoPopover::Format;
        s.new_video_fps = fps;
        cases.push((NewVideoPopover::Format, format!("{fps} fps"), s));
    }

    let started = std::time::Instant::now();
    for menu in [NewVideoPopover::Agent, NewVideoPopover::Format] {
        let key = format!("steady:{menu:?}");
        let (names, states): (Vec<_>, Vec<_>) = cases
            .iter()
            .filter(|(m, _, _)| *m == menu)
            .map(|(_, name, state)| (name.clone(), state.clone()))
            .unzip();
        assert_one_place(&key, &names, states);
    }

    // The command palette keeps one box whether many, a few or no commands match what is typed.
    let queries = ["", "re", "pla", "export", "zzzzzz"];
    let states: Vec<AppState> = queries
        .iter()
        .map(|query| {
            let mut s = base.clone();
            s.overlay = kino_ui::state::OverlayState::Palette {
                query: query.to_string(),
            };
            s
        })
        .collect();
    let names: Vec<String> = queries.iter().map(|q| format!("typed \"{q}\"")).collect();
    assert_one_place("steady:Palette", &names, states);

    println!(
        "headless_render [steady menus]: agent, shape and command palette hold still ({:.1} s)",
        started.elapsed().as_secs_f32()
    );
}

/// Draws `states` in one window and asserts the `remember_place` box `key` never moves or resizes.
fn assert_one_place(key: &str, names: &[String], states: Vec<AppState>) {
    let places =
        kino_ui::drive::places_across_states(states, 1280.0, 800.0, key).expect("draw menu states");
    let first = places[0].unwrap_or_else(|| panic!("{key} was not drawn for {}", names[0]));
    for (name, place) in names.iter().zip(&places) {
        let place = place.unwrap_or_else(|| panic!("{key} was not drawn for {name}"));
        let moved = [
            place.origin.x - first.origin.x,
            place.origin.y - first.origin.y,
            place.size.width - first.size.width,
            place.size.height - first.size.height,
        ]
        .into_iter()
        .any(|d| f32::from(d).abs() > 0.5);
        assert!(
            !moved,
            "{key} moved: {} at {first:?}, {name} at {place:?}",
            names[0]
        );
        let bottom = f32::from(place.origin.y + place.size.height);
        let right = f32::from(place.origin.x + place.size.width);
        assert!(
            f32::from(place.origin.y) >= 0.0 && bottom <= 800.0 && right <= 1280.0,
            "{key} runs out of the 1280x800 window for {name}: {place:?}"
        );
    }
}

fn every_screen_has_no_redundant_controls() {
    let cases = [
        ("home", {
            let mut s = AppState::demo_populated();
            s.screen = AppScreen::YourVideo;
            s.stage_mode = StageMode::NewVideo;
            s.home_vault_open = false;
            s
        }),
        ("home-vault", {
            let mut s = AppState::demo_populated();
            s.screen = AppScreen::YourVideo;
            s.stage_mode = StageMode::NewVideo;
            s.home_vault_open = true;
            s
        }),
        ("your-video", {
            let mut s = AppState::demo_populated();
            s.screen = AppScreen::YourVideo;
            s.stage_mode = StageMode::Live;
            s
        }),
        ("your-video-working-drawer-open", {
            let mut s = AppState::demo_populated();
            s.screen = AppScreen::YourVideo;
            s.stage_mode = StageMode::Live;
            s.drawer_open = true;
            s.drawer_tab = DrawerTab::Chat;
            s.voice.working = true;
            s.voice.work_phase = "Thinking".to_string();
            s.voice.headline = "Thinking".to_string();
            s.voice.work_started_at_ms = Some(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64 - 165_000)
                    .unwrap_or(0),
            );
            s.live_steps = vec![
                kino_ui::state::WorkStep {
                    summary: "Detect exact BPM and downbeat phase".into(),
                    target: "python3".into(),
                    done: true,
                    ..Default::default()
                },
                kino_ui::state::WorkStep {
                    summary: "Reading a file".into(),
                    target: "features.md".into(),
                    done: true,
                    ..Default::default()
                },
                kino_ui::state::WorkStep {
                    summary: "List footage durations and brand texture assets".into(),
                    target: "ffprobe".into(),
                    done: true,
                    ..Default::default()
                },
            ];
            s
        }),
        ("your-video-working-drawer-closed", {
            let mut s = AppState::demo_populated();
            s.screen = AppScreen::YourVideo;
            s.stage_mode = StageMode::Live;
            s.drawer_open = false;
            s.voice.working = true;
            s.voice.work_phase = "Thinking".to_string();
            s.voice.headline = "Thinking".to_string();
            s
        }),
        ("your-video-edits-open", {
            let mut s = AppState::demo_populated();
            s.screen = AppScreen::YourVideo;
            s.stage_mode = StageMode::Live;
            s.drawer_open = true;
            s.drawer_tab = DrawerTab::Chat;
            s.open_steps.insert("edits".to_string());
            s
        }),
        ("projects", {
            let mut s = AppState::demo_populated();
            s.screen = AppScreen::Projects;
            s
        }),
        ("settings", {
            let mut s = AppState::demo_populated();
            s.screen = AppScreen::Settings(SettingsSection::General);
            s
        }),
        ("settings-performance", {
            let mut s = AppState::demo_populated();
            s.screen = AppScreen::Settings(SettingsSection::Performance);
            s
        }),
    ];

    let keep_dir = std::env::var_os("KINO_KEEP_SNAPSHOT_DIR").map(PathBuf::from);
    if let Some(dir) = &keep_dir {
        fs::create_dir_all(dir).expect("create snapshot dir");
    }
    for (name, base_state) in cases {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let mut state = base_state.clone();
            state.settings.theme_mode = mode;
            state.settings.theme_preference = match mode {
                ThemeMode::Dark => ThemePreference::Dark,
                ThemeMode::Light => ThemePreference::Light,
            };
            let tag = mode.label().to_ascii_lowercase();
            let filename = format!("r6-{name}-{tag}.png");
            let out_path = match &keep_dir {
                Some(dir) => dir.join(&filename),
                None => temp_picture(&filename),
            };
            capture_workspace_png(state, 1280, 800, &out_path).unwrap_or_else(|e| {
                panic!(
                    "screen '{name}' ({}) failed to render cleanly (or hit R6 duplicate controls): {e}",
                    mode.label()
                )
            });
            let (pw, ph, bytes) = verify_png(&out_path, 1280, 800);
            println!("headless_render [r6-{name} / {tag}]: {pw}x{ph} ({bytes} bytes)");
            if keep_dir.is_none() {
                let _ = fs::remove_file(&out_path);
            }
        }
    }
}

fn run_pen_parity_qa() {
    use gpui::{App, AppContext, HeadlessAppContext, px, size};
    use kino_ui::desk::{DeskEntry, DeskItem};
    use kino_ui::state::{PlanProgress, PlanStepItem, SavedRefView, WorkStep};
    use kino_ui::theme::register_bundled_fonts;

    let out_dir = std::env::var_os("KINO_KEEP_SNAPSHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp/kino-pen-parity-qa"));
    fs::create_dir_all(&out_dir).expect("create qa dir");

    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("repo root")
        .to_path_buf();
    let refs_dir = repo_root.join(".scratch/whole-app-redesign/real-refs");
    let raycast_strip = refs_dir.join("raycast_strip_mid.jpg");
    let figma_strip = refs_dir.join("figma_strip_mid.jpg");
    let apple_strip = refs_dir.join("apple_strip_mid.jpg");

    // 1. Exact Pen-parity state (`g0x28F` Dark + `Awtog` Light) with real reference strips.
    let pen_state = |mode: ThemeMode| {
        let mut s = AppState::demo_agent_working(false);
        s.settings.theme_mode = mode;
        s.settings.theme_preference = match mode {
            ThemeMode::Dark => ThemePreference::Dark,
            ThemeMode::Light => ThemePreference::Light,
        };
        s.timeline_open = true;
        s.project.duration_secs = 5.0;
        s.scenes = vec![kino_ui::state::SceneSummary {
            id: "s1".into(),
            name: "Scene 1".into(),
            duration_secs: 5.0,
            empty: true,
        }];
        s.drawer_open = true;
        s.drawer_tab = DrawerTab::Chat;
        s.layers.clear();
        s.desk = vec![
            DeskEntry {
                key: "readme".into(),
                item: DeskItem::FileText {
                    name: "README.md".into(),
                    lines: vec![
                        "# godspeed".into(),
                        "Focused learning workspace".into(),
                        "with live source recall,".into(),
                        "practice cards and review of".into(),
                        "what you miss.".into(),
                    ],
                },
            },
            DeskEntry {
                key: "words".into(),
                item: DeskItem::Words {
                    said: "Studying reference trailers".into(),
                    target: "3 saved strips with notes".into(),
                },
            },
        ];
        s.studying.saved = vec![
            SavedRefView {
                id: "raycast".into(),
                title: "Raycast launch".into(),
                take: "Extreme close-up dark glass UI, slow push per shot, shallow focus edges."
                    .into(),
                strip_path: raycast_strip
                    .is_file()
                    .then(|| raycast_strip.to_string_lossy().into_owned()),
                studied: true,
            },
            SavedRefView {
                id: "figma".into(),
                title: "Studio launch".into(),
                take: "Macro pans over clean canvas surfaces.".into(),
                strip_path: figma_strip
                    .is_file()
                    .then(|| figma_strip.to_string_lossy().into_owned()),
                studied: true,
            },
            SavedRefView {
                id: "apple".into(),
                title: "Apple launch".into(),
                take: "Bold editorial cuts on clean matte planes.".into(),
                strip_path: apple_strip
                    .is_file()
                    .then(|| apple_strip.to_string_lossy().into_owned()),
                studied: true,
            },
        ];
        s.plan_progress = Some(PlanProgress {
            done: 0,
            total: 4,
            current: "Research launch trailers and inspect app captures".into(),
            awaiting_approval: true,
            steps: vec![
                PlanStepItem {
                    text: "Research launch trailers and inspect app captures".into(),
                    done: false,
                },
                PlanStepItem {
                    text: "Import soundtrack, assets, and fonts".into(),
                    done: false,
                },
                PlanStepItem {
                    text: "Build kinetic scenes synced to the track".into(),
                    done: false,
                },
                PlanStepItem {
                    text: "Review frames across every act and render".into(),
                    done: false,
                },
            ],
        });
        s.live_steps = vec![
            WorkStep {
                summary: "Read README.md".into(),
                detail: "learnharness".into(),
                done: true,
                ..Default::default()
            },
            WorkStep {
                summary: "Studying reference trailers".into(),
                detail: "3 saved strips with notes".into(),
                done: false,
                ..Default::default()
            },
            WorkStep {
                summary: "Fetching Scorned".into(),
                detail: "Waiting on download retry".into(),
                done: true,
                failed: true,
                ..Default::default()
            },
        ];
        s
    };

    for (tag, mode) in [("dark", ThemeMode::Dark), ("light", ThemeMode::Light)] {
        let path = out_dir.join(format!("pen-parity-{tag}.png"));
        capture_workspace_png(pen_state(mode), 1440, 900, &path).expect("pen parity render");
        println!("pen_parity_qa: wrote {}", path.display());
    }

    // 2. Re-verify Bug 1 (draft plan + waveform) and Bug 2 (startup working + playable audio).
    for (tag, mode) in [("dark", ThemeMode::Dark), ("light", ThemeMode::Light)] {
        let mut s = AppState::demo_agent_working(false);
        s.settings.theme_mode = mode;
        s.settings.theme_preference = match mode {
            ThemeMode::Dark => ThemePreference::Dark,
            ThemeMode::Light => ThemePreference::Light,
        };
        s.timeline_open = true;
        s.layers.clear();
        s.studying.saved = vec![
            SavedRefView {
                id: "r1".into(),
                title: "Raycast".into(),
                take: "extreme close-up dark glass UI, slow push per shot".into(),
                strip_path: None,
                studied: true,
            },
            SavedRefView {
                id: "r2".into(),
                title: "Linear".into(),
                take: "3D tilted dark UI drifting on pure black, clean depth".into(),
                strip_path: None,
                studied: true,
            },
        ];
        let p1 = out_dir.join(format!("verify-bug1-material-{tag}.png"));
        capture_workspace_png(s, 1280, 800, &p1).expect("bug1 render");

        let mut s2 = AppState::demo_agent_working(false);
        s2.settings.theme_mode = mode;
        s2.settings.theme_preference = match mode {
            ThemeMode::Dark => ThemePreference::Dark,
            ThemeMode::Light => ThemePreference::Light,
        };
        let p2 = out_dir.join(format!("verify-bug2-playable-audio-{tag}.png"));
        capture_workspace_png(s2, 1280, 800, &p2).expect("bug2 render");
    }

    // 3. Real `godspeed`-style live working session with stationary mouse (`reduce_motion = false`),
    // square 512x512 blue icon, `fly.py`, real `Rawthang - Scorned` energy waveform, and live steps.
    let icon_path = out_dir.join("godspeed-square-icon.png");
    {
        let mut img_buf = image::RgbaImage::new(512, 512);
        for (x, y, px_out) in img_buf.enumerate_pixels_mut() {
            let fx = (x as f32 - 256.0) / 256.0;
            let fy = (y as f32 - 256.0) / 256.0;
            let r = (fx * fx + fy * fy).sqrt();
            let ring = (r - 0.34).abs() < 0.085;
            if ring {
                *px_out = image::Rgba([242, 246, 255, 255]);
            } else {
                let g = (108.0 + (1.0 - fy * 0.5) * 38.0).clamp(0.0, 255.0) as u8;
                let b = (212.0 + (1.0 - r * 0.4) * 35.0).clamp(0.0, 255.0) as u8;
                *px_out = image::Rgba([54, g, b, 255]);
            }
        }
        img_buf.save(&icon_path).expect("save square icon");
    }

    let mut live_state = AppState::demo_agent_working(false);
    live_state.settings.theme_mode = ThemeMode::Dark;
    live_state.settings.theme_preference = ThemePreference::Dark;
    live_state.timeline_open = true;
    live_state.layers.clear();
    live_state.desk = vec![
        DeskEntry {
            key: "fly".into(),
            item: DeskItem::FileText {
                name: "fly.py".into(),
                lines: vec![
                    "# The hero loop, second cut.".into(),
                    "# camera flies round the rim.".into(),
                    "import csv, glob, math, os".into(),
                    "import numpy as np".into(),
                    "FILM = '/Users/seane/Code/learnharness'".into(),
                ],
            },
        },
        DeskEntry {
            key: "icon".into(),
            item: DeskItem::Picture {
                name: "godspeed-icon.png".into(),
                path: icon_path.to_string_lossy().into_owned(),
            },
        },
        DeskEntry {
            key: "scorned".into(),
            item: DeskItem::Sound {
                name: "Rawthang - Scorned".into(),
                src: "soundtrack:yt:ZiWd1hcDQGM".into(),
                peaks: (0..72)
                    .map(|i| {
                        let t = i as f32 / 72.0;
                        let drop = if t > 0.58 { 0.96 } else { 0.62 };
                        (drop * (0.45 + 0.55 * ((i * 7) % 11) as f32 / 10.0)).clamp(0.12, 1.0)
                    })
                    .collect(),
            },
        },
        DeskEntry {
            key: "step".into(),
            item: DeskItem::Words {
                said: "Save Apple Creator Studio kinetic morphing type reference".into(),
                target: "Searching library".into(),
            },
        },
    ];
    live_state.live_steps = vec![
        WorkStep {
            summary: "Analyze Rawthang - Scorned loudness and structure".into(),
            done: true,
            ..Default::default()
        },
        WorkStep {
            summary: "Searching library".into(),
            detail: "Save Apple Creator Studio kinetic morphing type reference".into(),
            done: false,
            ..Default::default()
        },
    ];

    let text_system = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || {
        gpui_platform::current_headless_renderer()
    });
    cx.update(|cx| cx.set_reduce_motion(false));
    let win = cx
        .open_window(size(px(1440.0), px(900.0)), move |_, cx: &mut App| {
            let fonts = register_bundled_fonts(cx);
            register_workspace_keybindings(cx);
            cx.new(|cx| KinoWorkspaceView::new(live_state, fonts, None, cx))
        })
        .expect("open live animation window");

    // Advance real wall-clock frames with ZERO mouse movement to verify visible continuous motion.
    let mut prev_stage_bytes: Option<Vec<u8>> = None;
    let mut moved_frames = 0usize;
    for step_idx in 0..5 {
        if step_idx > 0 {
            for _ in 0..18 {
                std::thread::sleep(std::time::Duration::from_millis(65));
                cx.update_window(win.into(), |_, window, cx| {
                    window.draw(cx).clear(cx);
                })
                .expect("draw frame");
            }
        } else {
            // Let initial entrance settle ~400ms first, then capture t=0..t=4 steady working motion.
            for _ in 0..10 {
                std::thread::sleep(std::time::Duration::from_millis(45));
                cx.update_window(win.into(), |_, window, cx| {
                    window.draw(cx).clear(cx);
                })
                .expect("draw settle frame");
            }
        }
        let img = cx
            .capture_screenshot(win.into())
            .expect("capture live frame");
        let raw = img.as_raw().to_vec();
        if let Some(prev) = &prev_stage_bytes {
            let changed = prev
                .as_chunks::<4>()
                .0
                .iter()
                .zip(raw.as_chunks::<4>().0)
                .filter(|(a, b)| {
                    a[0].abs_diff(b[0]) > 4 || a[1].abs_diff(b[1]) > 4 || a[2].abs_diff(b[2]) > 4
                })
                .count();
            let pct = (changed as f64 / (raw.len() as f64 / 4.0)) * 100.0;
            println!("godspeed stationary-mouse frame {step_idx}: changed={pct:.2}%");
            if pct > 0.25 {
                moved_frames += 1;
            }
        }
        prev_stage_bytes = Some(raw);
        let p = out_dir.join(format!("godspeed-live-t{step_idx}.png"));
        let file = fs::File::create(&p).expect("create png");
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), img.width(), img.height());
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().expect("png header");
        w.write_image_data(img.as_raw()).expect("png data");
    }
    assert!(
        moved_frames >= 3,
        "stationary-mouse live session must visibly animate across frames (moved={moved_frames})"
    );
    let _ = fs::remove_file(&icon_path);
}

fn multi_prompt_queue_and_steer_renders_cleanly_dark_and_light(keep_dir: Option<&std::path::Path>) {
    use kino_ui::state::QueuedChatItem;
    use kino_ui::{DriveStep, drive_workspace};

    let temp_dir = temp_picture("kino-queue-steer-qa");
    let out_dir = keep_dir
        .map(PathBuf::from)
        .unwrap_or_else(|| temp_dir.clone());
    fs::create_dir_all(&out_dir).expect("create qa out dir");

    for (mode, suffix) in [(ThemeMode::Dark, "dark"), (ThemeMode::Light, "light")] {
        let mut s = AppState::demo_populated();
        s.settings.theme_mode = mode;
        s.settings.theme_preference = match mode {
            ThemeMode::Dark => ThemePreference::Dark,
            ThemeMode::Light => ThemePreference::Light,
        };
        s.screen = AppScreen::YourVideo;
        s.stage_mode = StageMode::Live;
        s.drawer_open = true;
        s.drawer_tab = DrawerTab::Chat;
        s.voice.working = true;
        s.voice.work_phase = "Editing".to_string();
        s.voice.headline = "Editing the hero reveal...".to_string();
        s.queued_messages = vec![
            QueuedChatItem {
                id: "q-1".to_string(),
                text: "tighten intro pacing to hit the bass drop at 0:04".to_string(),
                frame_time_secs: Some(4.0),
            },
            QueuedChatItem {
                id: "q-2".to_string(),
                text: "add subtle warm grain over the closing logo".to_string(),
                frame_time_secs: None,
            },
        ];

        // Click inside the composer field, type a prompt so Queue + Steer appear alongside Next up.
        let steps = vec![
            DriveStep::Wait(120),
            DriveStep::Shot(format!("queue-steer-empty-{suffix}")),
            DriveStep::Click(1100.0, 738.0),
            DriveStep::Wait(40),
            DriveStep::Type("switch to darker lighting now".to_string()),
            DriveStep::Wait(120),
            DriveStep::Shot(format!("queue-steer-typed-{suffix}")),
        ];
        let written = drive_workspace(s, 1280.0, 800.0, &steps, &out_dir).expect("drive workspace");
        assert_eq!(written.len(), 2);
        for path in &written {
            let p = std::path::Path::new(path);
            assert!(p.exists(), "expected rendered frame {}", p.display());
            assert!(
                fs::metadata(p).map(|m| m.len()).unwrap_or(0) > 10_000,
                "rendered PNG should be non-trivial"
            );
        }
    }

    if keep_dir.is_none() {
        let _ = fs::remove_dir_all(&temp_dir);
    } else if let Some(dir) = keep_dir {
        // Also verify the live research-phase crafting stage (before strips/peaks land) renders
        // the studio cadence meter + real live step headline + quiet subtitle in Dark and Light,
        // and that the right header stays on one single row without bouncing Edits 1.
        for (mode, suffix) in [(ThemeMode::Dark, "dark"), (ThemeMode::Light, "light")] {
            let mut s = AppState::demo_empty_1s();
            s.settings.theme_mode = mode;
            s.settings.theme_preference = match mode {
                ThemeMode::Dark => ThemePreference::Dark,
                ThemeMode::Light => ThemePreference::Light,
            };
            s.screen = AppScreen::YourVideo;
            s.stage_mode = StageMode::Live;
            s.drawer_open = true;
            s.drawer_tab = DrawerTab::Chat;
            s.timeline_open = false;
            s.scenes = vec![kino_ui::state::SceneSummary {
                id: "scene-1".into(),
                name: "Scene 1".into(),
                duration_secs: 5.0,
                empty: true,
            }];
            s.voice.working = true;
            s.voice.work_phase = "Searching library".to_string();
            s.voice.headline =
                "Searching library: Find the requested song Scorned by Rawthang...".to_string();
            s.live_steps = vec![
                kino_ui::state::WorkStep {
                    summary: "Inspect godspeed site and app assets".into(),
                    done: true,
                    ..Default::default()
                },
                kino_ui::state::WorkStep {
                    summary: "Searching library".into(),
                    detail: "Find the requested song Scorned by Rawthang".into(),
                    done: false,
                    ..Default::default()
                },
            ];
            let path = dir.join(format!("stage-live-research-{suffix}.png"));
            capture_workspace_png(s, 1280, 800, &path).expect("capture live research stage");
        }
    }
}

fn capture_model_swarm_recorder_qa_pngs() {
    use kino_agent::providers::ProviderKind;
    use kino_agent::recorder::RecordingSnapshot;
    use kino_agent::swarm::{SwarmSession, SwarmWorkerSpec, SwarmWorkerState, SwarmWorkerStatus};
    use kino_ui::state::{
        AgentModelChoice, AgentModelList, NewVideoPopover, PendingModelSwitch, RecorderTargetMode,
        RecorderTargetOption, SwarmPickerField, SwarmSlotDraft, SwarmSlotPicker,
    };

    let out_dir = match std::env::var_os("KINO_MODEL_SWARM_RECORDER_QA") {
        Some(v) if !v.is_empty() && v != "1" => PathBuf::from(v),
        _ => temp_picture("kino-ui-qa"),
    };
    fs::create_dir_all(&out_dir).expect("create ui-qa dir");

    let base_models = || {
        let mut lists = std::collections::BTreeMap::new();
        lists.insert(
            "claude-code".to_string(),
            AgentModelList {
                models: vec![
                    AgentModelChoice {
                        id: "opus-4.6".into(),
                        name: "Opus 4.6".into(),
                        efforts: vec!["low".into(), "medium".into(), "high".into()],
                        watches_video: true,
                    },
                    AgentModelChoice {
                        id: "sonnet-4.6".into(),
                        name: "Sonnet 4.6".into(),
                        efforts: vec!["low".into(), "medium".into(), "high".into()],
                        watches_video: false,
                    },
                ],
                default_efforts: vec!["medium".into(), "high".into()],
            },
        );
        lists.insert(
            "codex".to_string(),
            AgentModelList {
                models: vec![AgentModelChoice {
                    id: "gpt-5-codex".into(),
                    name: "GPT-5 Codex".into(),
                    efforts: vec!["medium".into(), "high".into(), "xhigh".into()],
                    watches_video: false,
                }],
                default_efforts: vec!["medium".into(), "high".into()],
            },
        );
        lists.insert(
            "agy".to_string(),
            AgentModelList {
                models: vec![AgentModelChoice {
                    id: "gemini-3-pro".into(),
                    name: "Gemini 3 Pro".into(),
                    efforts: vec!["low".into(), "high".into()],
                    watches_video: true,
                }],
                default_efforts: vec!["low".into(), "high".into()],
            },
        );
        lists
    };

    for (mode, suffix) in [(ThemeMode::Dark, "dark"), (ThemeMode::Light, "light")] {
        let set_mode = |s: &mut AppState| {
            s.settings.theme_mode = mode;
            s.settings.theme_preference = match mode {
                ThemeMode::Dark => ThemePreference::Dark,
                ThemeMode::Light => ThemePreference::Light,
            };
            s.screen = AppScreen::YourVideo;
            s.stage_mode = StageMode::Live;
            s.drawer_open = true;
            s.drawer_tab = DrawerTab::Chat;
            s.agent_model_lists = base_models();
            s.settings.selected_agent_app = "Claude Code".to_string();
            s.settings
                .agent_models
                .insert("claude-code".to_string(), "opus-4.6".to_string());
            s.settings
                .agent_efforts
                .insert("claude-code".to_string(), "medium".to_string());
            s.active_chat_provider = Some("claude-code".to_string());
            s.active_chat_has_session = true;
            s.active_chat_message_count = 10;
        };

        // 1. Model Switcher popover with visible cache-reset & video-downgrade warning.
        let mut s_model = AppState::demo_populated();
        set_mode(&mut s_model);
        s_model.model_switch_open = true;
        s_model.model_switch_provider = Some("claude-code".to_string());
        s_model.model_switch_pending = Some(PendingModelSwitch {
            provider: "claude-code".to_string(),
            model: Some("sonnet-4.6".to_string()),
            effort: Some("high".to_string()),
        });
        capture_workspace_png(
            s_model,
            1440,
            900,
            &out_dir.join(format!("model-switch-{suffix}.png")),
        )
        .expect("model-switch png");

        // 2a. Home screen with Agent popover open in Swarm mode (open Model dropdown list).
        let sample_slots = vec![
            SwarmSlotDraft {
                id: "director-1".into(),
                role: "director".into(),
                provider: "claude-code".into(),
                model: Some("opus-4.6".into()),
                effort: Some("high".into()),
                focus: "Pacing and scene flow".into(),
            },
            SwarmSlotDraft {
                id: "motion-2".into(),
                role: "motion".into(),
                provider: "codex".into(),
                model: Some("gpt-5-codex".into()),
                effort: Some("high".into()),
                focus: "Typography and transitions".into(),
            },
            SwarmSlotDraft {
                id: "sound-3".into(),
                role: "sound".into(),
                provider: "agy".into(),
                model: Some("gemini-3-pro".into()),
                effort: Some("low".into()),
                focus: "Beat sync and loudness".into(),
            },
        ];
        let mut s_home_swarm = AppState::demo_new_video(DockLayout::TahoeGlass);
        set_mode(&mut s_home_swarm);
        s_home_swarm.stage_mode = StageMode::NewVideo;
        s_home_swarm.drawer_open = false;
        s_home_swarm.timeline_open = false;
        s_home_swarm.agent_model_lists = base_models();
        s_home_swarm.new_video_popover = NewVideoPopover::Agent;
        s_home_swarm.swarm_mode = true;
        s_home_swarm.swarm_slots = sample_slots.clone();
        s_home_swarm.swarm_picker = Some(SwarmSlotPicker {
            slot_id: "director-1".into(),
            field: SwarmPickerField::Model,
        });
        capture_workspace_png(
            s_home_swarm,
            1440,
            900,
            &out_dir.join(format!("swarm-home-{suffix}.png")),
        )
        .expect("swarm-home png");

        // 2b. Project chat composer popover open in Swarm mode.
        let mut s_chat_swarm = AppState::demo_populated();
        set_mode(&mut s_chat_swarm);
        s_chat_swarm.agent_model_lists = base_models();
        s_chat_swarm.model_switch_open = true;
        s_chat_swarm.swarm_mode = true;
        s_chat_swarm.swarm_slots = sample_slots.clone();
        capture_workspace_png(
            s_chat_swarm,
            1440,
            900,
            &out_dir.join(format!("swarm-chat-popover-{suffix}.png")),
        )
        .expect("swarm-chat-popover png");

        // 2c. Project chat with compact live Swarm strip (one worker expanded + steer target).
        let mut s_live = AppState::demo_populated();
        set_mode(&mut s_live);
        s_live.agent_model_lists = base_models();
        s_live.swarm_mode = true;
        s_live.swarm_slots = sample_slots;
        s_live.swarm_expanded_worker = Some("director-1".into());
        s_live.swarm_steer_target = Some("director-1".into());
        s_live.swarm_session = Some(SwarmSession {
            id: "sw-qa".into(),
            project_id: s_live.project.id.clone(),
            goal: "Cut a punchy 40s teaser with beat-synced titles and tight SFX hits.".into(),
            created_at: "2026-12-20T18:00:00Z".into(),
            workers: vec![
                SwarmWorkerState {
                    spec: SwarmWorkerSpec {
                        id: "director-1".into(),
                        role: "director".into(),
                        provider: ProviderKind::ClaudeCode,
                        model: Some("opus-4.6".into()),
                        effort: Some("high".into()),
                        focus: "Pacing and scene flow".into(),
                    },
                    agent_name: "Agent 1".into(),
                    status: SwarmWorkerStatus::Running,
                    summary: Some("Locking storyboard beats around the 0:18 drop.".into()),
                    output: None,
                    error: None,
                    started_at: Some("2026-12-20T18:00:01Z".into()),
                    finished_at: None,
                },
                SwarmWorkerState {
                    spec: SwarmWorkerSpec {
                        id: "motion-2".into(),
                        role: "motion".into(),
                        provider: ProviderKind::Codex,
                        model: Some("gpt-5-codex".into()),
                        effort: Some("high".into()),
                        focus: "Typography and transitions".into(),
                    },
                    agent_name: "Agent 2".into(),
                    status: SwarmWorkerStatus::Paused,
                    summary: Some("Waiting on title lock".into()),
                    output: None,
                    error: None,
                    started_at: Some("2026-12-20T18:00:02Z".into()),
                    finished_at: None,
                },
                SwarmWorkerState {
                    spec: SwarmWorkerSpec {
                        id: "sound-3".into(),
                        role: "sound".into(),
                        provider: ProviderKind::Agy,
                        model: Some("gemini-3-pro".into()),
                        effort: Some("low".into()),
                        focus: "Beat sync and loudness".into(),
                    },
                    agent_name: "Agent 3".into(),
                    status: SwarmWorkerStatus::Done,
                    summary: Some("Beat grid mapped".into()),
                    output: None,
                    error: None,
                    started_at: Some("2026-12-20T18:00:02Z".into()),
                    finished_at: Some("2026-12-20T18:00:35Z".into()),
                },
            ],
        });
        capture_workspace_png(
            s_live,
            1440,
            900,
            &out_dir.join(format!("swarm-live-strip-{suffix}.png")),
        )
        .expect("swarm-live-strip png");

        // 3. Unified Screen Recorder topbar pod + open setup popover with last-saved notice.
        let mut s_rec = AppState::demo_populated();
        set_mode(&mut s_rec);
        s_rec.recorder_popover_open = true;
        s_rec.recorder_permission_screen = Some(true);
        s_rec.recorder_target_mode = RecorderTargetMode::Window;
        s_rec.recorder_windows = vec![
            RecorderTargetOption {
                id: 101,
                is_display: false,
                title: "kino - Demo cut".into(),
                subtitle: "1440x900".into(),
                main: false,
            },
            RecorderTargetOption {
                id: 102,
                is_display: false,
                title: "Safari - Docs".into(),
                subtitle: "1280x820".into(),
                main: false,
            },
            RecorderTargetOption {
                id: 103,
                is_display: false,
                title: "Figma - Storyboard".into(),
                subtitle: "1440x900".into(),
                main: false,
            },
        ];
        s_rec.recorder_selected_target_id = Some(101);
        s_rec.recorder_system_audio = true;
        s_rec.recorder_mic = true;
        s_rec.recorder_snapshot = RecordingSnapshot {
            last_saved_name: Some("walkthrough-take-1.mp4".into()),
            last_saved_media_id: Some("media-rec-1".into()),
            last_saved_src: Some("/api/media/media-rec-1".into()),
            ..RecordingSnapshot::default()
        };
        capture_workspace_png(
            s_rec,
            1440,
            900,
            &out_dir.join(format!("recorder-popover-{suffix}.png")),
        )
        .expect("recorder-popover png");
    }
}
