//! The one soft light behind the whole window. Its color says what the edit is doing: orange while
//! an agent edits, teal and blue while it mixes sound, blue when it is the person's turn, green
//! when a film is saved or ready, red for a problem.
//!
//! How it flows: `mood_of` reads the state, `LightField` asks a background task for that mood's
//! picture (drawn once, then kept), and `layer` paints it over the full window, fading each new
//! picture in above the ones already showing. `spill_color` and `Glow` join the video to it: the
//! video's own color tints the field around it, and its edge pixels fade outward into the field.

use std::cell::RefCell;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, Bounds, Context, Div, IntoElement, ObjectFit, ParentElement, RenderImage, Styled,
    StyledImage, Task, Window, canvas, div, img, px,
};
use image::{Frame, RgbaImage};
use kino_agent::swarm::SwarmWorkerStatus;
use smallvec::smallvec;

use crate::motion::{CubicBezier, REDUCED_FADE, SoftValue, motion_reduced};
use crate::state::{AppScreen, AppState, DecisionKind, StageMode};
use crate::theme::{KinoTheme, ThemeMode};

/// Size of a field picture. One side stays over 512 px, so GPUI gives it a texture of its own and
/// its edges never pick up pixels of a neighbor.
pub const FIELD_W: usize = 720;
pub const FIELD_H: usize = 470;
/// How long the light takes to change.
pub const LIGHT_FADE: Duration = Duration::from_millis(1400);
/// `spill_color` reads this part of a frame's width in from its right and bottom edge.
const SPILL_DEEP: f32 = 0.13;

/// The space the shapes are placed in; the picture is stretched over the window.
const SPACE_W: f32 = 1440.0;
const SPACE_H: f32 = 940.0;
/// The light is computed on a grid this coarse and blended between: it has no detail finer.
const CELL: usize = 8;
const GRID_W: usize = SPACE_W as usize / CELL + 1;
const GRID_H: usize = SPACE_H as usize / CELL + 2;
/// Pictures kept (1.4 MB each).
const KEPT: usize = 12;
/// Pictures fading at once; a further change waits for the oldest fade to end.
const MAX_LAYERS: usize = 4;
const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];
const LIGHT_EASE: CubicBezier = CubicBezier::new(0.4, 0.0, 0.2, 1.0);

/// What the light says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mood {
    /// Home, with the prompt.
    Home,
    /// Home with the projects lined up.
    Line,
    /// Home with the tools open.
    Tools,
    /// The agent works and the video has no picture yet.
    Draft,
    /// The agent edits.
    Cut,
    /// Several agents edit.
    Team,
    /// The agent works on the sound.
    Mix,
    /// The person picks one of several pictures.
    Pick,
    /// The person's answer or first note is awaited.
    Wait,
    /// The film is being saved.
    Save,
    /// The cut is ready, or the film is saved.
    Done,
    /// Something went wrong.
    Stop,
    /// Settings.
    Set,
    /// The film plays over the full window.
    Play,
}

impl Mood {
    pub const ALL: [Self; 14] = [
        Self::Home,
        Self::Line,
        Self::Tools,
        Self::Draft,
        Self::Cut,
        Self::Team,
        Self::Mix,
        Self::Pick,
        Self::Wait,
        Self::Save,
        Self::Done,
        Self::Stop,
        Self::Set,
        Self::Play,
    ];

    /// Whether the video is on screen, so its color reaches the field.
    fn takes_spill(self) -> bool {
        !matches!(self, Self::Home | Self::Line | Self::Tools | Self::Set)
    }
}

/// The mood for what the app shows and what the agents do now.
pub fn mood_of(state: &AppState) -> Mood {
    match state.screen {
        AppScreen::Settings(_) => return Mood::Set,
        AppScreen::Projects => return Mood::Line,
        AppScreen::YourVideo => {}
    }
    if state.stage_mode == StageMode::NewVideo {
        return if state.tools_open {
            Mood::Tools
        } else if state.home_vault_open {
            Mood::Line
        } else {
            Mood::Home
        };
    }
    if let StageMode::Decision(kind) = state.stage_mode {
        return match kind {
            DecisionKind::Pick
            | DecisionKind::Variants
            | DecisionKind::Judge
            | DecisionKind::TrySketch => Mood::Pick,
            DecisionKind::Stop | DecisionKind::Approval | DecisionKind::TryQuestion => Mood::Wait,
        };
    }
    if state.playing && state.stage_shows_video() {
        return Mood::Play;
    }
    if has_problem(state) {
        return Mood::Stop;
    }
    if state.voice.active_render.is_some() {
        return Mood::Save;
    }
    if state.render_done.is_some() {
        return Mood::Done;
    }
    if awaits_person(state) {
        return Mood::Wait;
    }
    let workers = active_workers(state);
    let working = state.voice.working || workers > 0 || state.crew.iter().any(|c| c.working);
    if working {
        return if workers > 1 {
            Mood::Team
        } else if works_on_sound(state) {
            Mood::Mix
        } else if state.stage_awaiting_visuals() || state.scenes.iter().any(|scene| scene.empty) {
            // Shots are still being laid out.
            Mood::Draft
        } else {
            Mood::Cut
        };
    }
    if state.video_empty() {
        Mood::Wait
    } else {
        Mood::Done
    }
}

/// The mood on screen: `mood_of`, without the short changes between two steps of an agent.
pub fn shown_mood(state: &AppState) -> Mood {
    state.shown_mood.unwrap_or_else(|| mood_of(state))
}

/// Keeps the mood on screen steady. An agent goes from step to step with short gaps, in which
/// the video looks finished or empty for a moment; a mood that comes from the agent has to last
/// `MoodHold::WAIT` before it shows. What the person does shows at once.
#[derive(Default)]
pub struct MoodHold {
    /// The project and the mood on screen.
    shown: Option<(String, Mood)>,
    next: Option<(Mood, Instant)>,
}

impl MoodHold {
    pub const WAIT: Duration = Duration::from_millis(900);

    /// The mood to show now, and how long until the next one may show.
    pub fn step(&mut self, project: &str, mood: Mood, now: Instant) -> (Mood, Option<Duration>) {
        let by_agent = |mood: Mood| {
            matches!(
                mood,
                Mood::Draft | Mood::Cut | Mood::Team | Mood::Mix | Mood::Wait | Mood::Done
            )
        };
        if let Some((of, shown)) = &self.shown
            && of == project
            && *shown != mood
            && by_agent(*shown)
            && by_agent(mood)
        {
            let since = match self.next {
                Some((next, since)) if next == mood => since,
                _ => now,
            };
            self.next = Some((mood, since));
            let waited = now.saturating_duration_since(since);
            if waited < Self::WAIT {
                return (*shown, Some(Self::WAIT - waited));
            }
        }
        self.next = None;
        if self
            .shown
            .as_ref()
            .is_none_or(|(of, was)| of != project || *was != mood)
        {
            self.shown = Some((project.to_string(), mood));
        }
        (mood, None)
    }
}

fn has_problem(state: &AppState) -> bool {
    let render_failed =
        state.status_flash.as_deref().is_some_and(|t| {
            t.starts_with("Render failed") || t.starts_with("Could not start render")
        }) || state.open_render_failed().is_some();
    let team_failed = shown_swarm(state).is_some_and(|workers| {
        workers
            .iter()
            .any(|w| w.status == SwarmWorkerStatus::Failed)
            && !workers.iter().any(|w| w.status.is_active())
    });
    let no_agent = state.agent_missing.is_some() && !state.voice.working && !state.held;
    render_failed || team_failed || no_agent
}

/// The agent stopped for the person: it is paused, or a plan, an approval or a need is open.
fn awaits_person(state: &AppState) -> bool {
    state.held
        || state
            .plan_progress
            .as_ref()
            .is_some_and(|p| p.total > 0 && p.awaiting_approval)
        || state.needs_items.iter().any(|n| !n.elsewhere)
        || state.notes_view.needs.iter().any(|n| n.answered.is_none())
}

fn shown_swarm(state: &AppState) -> Option<&[kino_agent::swarm::SwarmWorkerState]> {
    state
        .swarm_session
        .as_ref()
        .filter(|s| state.swarm_strip_dismissed_id.as_deref() != Some(s.id.as_str()))
        .map(|s| s.workers.as_slice())
}

fn active_workers(state: &AppState) -> usize {
    shown_swarm(state).map_or(0, |w| w.iter().filter(|w| w.status.is_active()).count())
}

/// The running step (or, between calls, the phase line) names sound or music.
fn works_on_sound(state: &AppState) -> bool {
    const WORDS: [&str; 11] = [
        "sound",
        "sounds",
        "soundtrack",
        "music",
        "song",
        "songs",
        "audio",
        "sfx",
        "mix",
        "mixing",
        "voiceover",
    ];
    let says = |text: &str| {
        text.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|w| WORDS.iter().any(|known| w.eq_ignore_ascii_case(known)))
    };
    let mut running = state.live_steps.iter().filter(|s| !s.done).peekable();
    if running.peek().is_some() {
        return running.any(|s| says(&s.summary) || says(&s.detail));
    }
    says(&state.voice.work_phase) || says(&state.voice.headline)
}

/// Where the video sits, as fractions of the window. Give the place it settles at, not every step
/// of a move: a new place asks for a new picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StageRect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Default for StageRect {
    fn default() -> Self {
        Self {
            left: 0.0,
            top: 0.0,
            right: 1120.0 / SPACE_W,
            bottom: 630.0 / SPACE_H,
        }
    }
}

impl StageRect {
    /// The rectangle of `bounds` in a window of `window_w` by `window_h`.
    pub fn of_window(bounds: [f32; 4], window_w: f32, window_h: f32) -> Self {
        let (w, h) = (window_w.max(1.0), window_h.max(1.0));
        let [x, y, width, height] = bounds;
        Self {
            left: x / w,
            top: y / h,
            right: (x + width) / w,
            bottom: (y + height) / h,
        }
    }

    /// Whole percents: smaller moves keep the same picture.
    fn percents(self) -> [i16; 4] {
        [self.left, self.top, self.right, self.bottom]
            .map(|v| (v.clamp(-1.0, 2.0) * 100.0).round() as i16)
    }
}

/// What one field picture depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FieldKey {
    mood: Mood,
    light: bool,
    /// The video's color and its place in percents of the window.
    spill: Option<([u8; 3], [i16; 4])>,
}

impl FieldKey {
    fn new(mood: Mood, light: bool, spill: Option<[u8; 3]>, stage: StageRect) -> Self {
        let place = if mood == Mood::Play {
            [0; 4]
        } else {
            stage.percents()
        };
        Self {
            mood,
            light,
            spill: spill.filter(|_| mood.takes_spill()).map(|c| (c, place)),
        }
    }
}

/// Colors from the faintest light to the strongest, as sRGB hex.
type Ramp = [u32; 4];

/// One ribbon of light: `path` points are x, y, width and strength. `near` colors it, `far` is a
/// neighboring color it drifts to and back.
struct Shape {
    path: &'static [[f32; 4]],
    seed: f32,
    dark: [Ramp; 2],
    light: [Ramp; 2],
    /// Strength of the dark colors.
    gain: f32,
    /// Full strength is measured under the video only (from y 630 down).
    below_video: bool,
}

const DARK: f32 = 0.38;
const RAMP_STOPS: [f32; 4] = [0.0, 0.35, 0.7, 1.0];

const ORANGE: [Ramp; 2] = [
    [0x110605, 0x300f07, 0x78290d, 0xbd4c12],
    [0x10060a, 0x300d12, 0x6c1d1a, 0xa03a1c],
];
const TEAL: [Ramp; 2] = [
    [0x061319, 0x08303c, 0x0b5a68, 0x12788a],
    [0x071022, 0x0b2449, 0x104479, 0x17609a],
];
const CALL_BLUE: [Ramp; 2] = [
    [0x080c1a, 0x10204a, 0x1b4196, 0x2a62d2],
    [0x07101c, 0x0c2744, 0x134a7a, 0x1c6aa8],
];
const BLUE: [Ramp; 2] = [
    [0x070a12, 0x0f1c38, 0x1d3f78, 0x3568b8],
    [0x060d14, 0x0c2436, 0x16476a, 0x2873a4],
];
const GREEN: [Ramp; 2] = [
    [0x06120c, 0x0b2a1a, 0x135032, 0x1d7348],
    [0x06141a, 0x0b2a2e, 0x114a48, 0x186a5c],
];
const RED: [Ramp; 2] = [
    [0x110508, 0x330b14, 0x7a1826, 0xb92c38],
    [0x0e0510, 0x2a0c1c, 0x5c1630, 0x94253e],
];

const PALE_TEAL: [Ramp; 2] = [
    [0xe7f0f1, 0xd4e8eb, 0xbbdfe5, 0xa2d6de],
    [0xe8eef4, 0xd5e3f0, 0xbdd5ea, 0xa6c8e5],
];
const PALE_BLUE: [Ramp; 2] = [
    [0xe9eef4, 0xd9e4f2, 0xc1d4ef, 0xa9c5ec],
    [0xe7eff3, 0xd4e6ee, 0xbddbe9, 0xa5cfe3],
];
const PALE_GREEN: [Ramp; 2] = [
    [0xe9f0ec, 0xd8e9df, 0xbfe2cc, 0xa5dab8],
    [0xe6eff1, 0xd3e7e9, 0xbbe0de, 0xa2d8cf],
];
/// Saving and saved: greener than the mint that stands behind the edit.
const PALE_LEAF: [Ramp; 2] = [
    [0xe8f2e6, 0xd2ead0, 0xb3deb2, 0x97d198],
    [0xe6f1ea, 0xcee8d8, 0xaedcc2, 0x92d0aa],
];
const PALE_RED: [Ramp; 2] = [
    [0xf3eceb, 0xf2dddc, 0xf1c8c8, 0xf0b3b4],
    [0xf2ecec, 0xefdcdc, 0xecc6c9, 0xe9b1b6],
];

/// The dim blue air over Home's dark light (its rain picture's own average color).
const HOME_AIR: u32 = 0x061119;

/// Where the light of each mood lies. `None`: Play has no ribbon, only the film's own color.
fn shape(mood: Mood, light: bool) -> Option<Shape> {
    let shape = |path, seed, dark, light| Shape {
        path,
        seed,
        dark,
        light,
        gain: DARK,
        below_video: false,
    };
    // On the light theme the edit stands on one mint field, as in the design; what kino does is
    // then told by the words and by the shades below for sound, questions, saving and problems.
    if light && matches!(mood, Mood::Draft | Mood::Cut | Mood::Team) {
        return Some(shape(
            &[
                [0., 900., 130., 0.5],
                [560., 860., 130., 0.7],
                [1050., 850., 130., 0.75],
                [1310., 620., 130., 0.6],
                [1330., 330., 130., 0.6],
                [1270., 110., 140., 1.0],
            ],
            5.2,
            ORANGE,
            PALE_GREEN,
        ));
    }
    Some(match mood {
        Mood::Home => Shape {
            gain: DARK * 0.9,
            ..shape(
                &[
                    [-60., 960., 150., 0.5],
                    [420., 930., 150., 0.8],
                    [760., 900., 170., 1.0],
                    [1150., 930., 150., 0.75],
                    [1500., 960., 140., 0.5],
                ],
                1.3,
                BLUE,
                PALE_BLUE,
            )
        },
        Mood::Line => Shape {
            gain: DARK * 0.9,
            ..shape(
                &[
                    [-60., 560., 160., 0.45],
                    [400., 520., 200., 0.75],
                    [720., 500., 250., 1.0],
                    [1040., 520., 200., 0.75],
                    [1500., 560., 160., 0.45],
                ],
                1.3,
                BLUE,
                PALE_BLUE,
            )
        },
        Mood::Tools => Shape {
            gain: DARK * 0.9,
            ..shape(
                &[
                    [-60., 960., 130., 0.3],
                    [420., 640., 200., 0.7],
                    [720., 600., 230., 1.0],
                    [1050., 640., 200., 0.7],
                    [1500., 960., 130., 0.3],
                ],
                1.3,
                BLUE,
                PALE_BLUE,
            )
        },
        Mood::Draft => shape(
            &[
                [60., 860., 110., 1.0],
                [420., 870., 110., 0.7],
                [900., 880., 90., 0.2],
                [1290., 600., 120., 0.3],
                [1290., 150., 150., 0.95],
            ],
            2.6,
            ORANGE,
            PALE_GREEN,
        ),
        Mood::Cut => Shape {
            below_video: true,
            ..shape(
                &[
                    [330., 860., 80., 0.2],
                    [570., 790., 130., 1.0],
                    [960., 820., 100., 0.55],
                    [1280., 690., 110., 0.4],
                    [1340., 400., 120., 0.42],
                    [1280., 130., 130., 0.8],
                ],
                0.4,
                ORANGE,
                PALE_GREEN,
            )
        },
        Mood::Team => shape(
            &[
                [110., 860., 90., 0.7],
                [560., 790., 110., 1.0],
                [840., 800., 90., 0.7],
                [1010., 850., 90., 0.75],
                [1290., 560., 150., 0.7],
                [1290., 130., 130., 0.8],
            ],
            0.4,
            ORANGE,
            PALE_GREEN,
        ),
        Mood::Mix => Shape {
            below_video: true,
            ..shape(
                &[
                    [0., 930., 100., 0.7],
                    [560., 900., 120., 1.0],
                    [1050., 880., 120., 0.75],
                    [1300., 650., 150., 0.5],
                    [1330., 330., 150., 0.6],
                    [1290., 90., 150., 0.75],
                ],
                2.1,
                TEAL,
                PALE_TEAL,
            )
        },
        Mood::Pick => shape(
            &[
                [180., 800., 120., 0.5],
                [560., 800., 140., 0.6],
                [960., 790., 130., 0.7],
                [1290., 560., 150., 0.9],
                [1290., 320., 170., 1.0],
            ],
            3.3,
            BLUE,
            PALE_BLUE,
        ),
        Mood::Wait => Shape {
            below_video: true,
            ..shape(
                &[
                    [300., 960., 120., 0.1],
                    [1000., 900., 120., 0.2],
                    [1300., 860., 130., 0.42],
                    [1290., 340., 170., 1.0],
                    [1330., 90., 150., 0.6],
                ],
                3.3,
                CALL_BLUE,
                PALE_BLUE,
            )
        },
        Mood::Save => shape(
            &[
                [0., 820., 110., 1.0],
                [330., 820., 110., 0.95],
                [650., 830., 120., 1.0],
                [800., 840., 60., 0.2],
                [1290., 560., 110., 0.3],
                [1290., 130., 150., 0.85],
            ],
            5.2,
            GREEN,
            PALE_LEAF,
        ),
        Mood::Done => Shape {
            below_video: true,
            ..shape(
                &[
                    [0., 900., 130., 0.6],
                    [560., 860., 130., 0.8],
                    [1050., 850., 130., 0.85],
                    [1310., 620., 130., 0.6],
                    [1330., 330., 130., 0.6],
                    [1270., 110., 140., 1.0],
                ],
                5.2,
                GREEN,
                PALE_LEAF,
            )
        },
        Mood::Stop => shape(
            &[
                [330., 960., 120., 0.12],
                [1000., 900., 110., 0.25],
                [1300., 840., 130., 0.4],
                [1290., 330., 170., 1.0],
                [1330., 90., 150., 0.6],
            ],
            3.3,
            RED,
            PALE_RED,
        ),
        Mood::Set => shape(
            &[
                [150., 900., 170., 0.35],
                [420., 560., 200., 0.35],
                [900., 420., 300., 1.0],
                [1250., 240., 230., 0.8],
            ],
            3.9,
            BLUE,
            PALE_BLUE,
        ),
        Mood::Play => return None,
    })
}

fn linear(hex: u32) -> [f32; 3] {
    [16, 8, 0].map(|shift| (((hex >> shift) & 0xff) as f32 / 255.0).powf(2.2))
}

fn linear_rgb(rgb: [u8; 3]) -> [f32; 3] {
    rgb.map(|v| (f32::from(v) / 255.0).powf(2.2))
}

fn luminance(c: [f32; 3]) -> f32 {
    c[0] * LUMA[0] + c[1] * LUMA[1] + c[2] * LUMA[2]
}

/// `a` moved toward `b` by `t`.
fn blend(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

fn smooth(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    v * v * (3.0 - 2.0 * v)
}

fn smoother(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    v * v * v * (v * (6.0 * v - 15.0) + 10.0)
}

/// Bends the space, so no light is a straight band.
fn warp(x: f32, y: f32, s: f32) -> (f32, f32) {
    (
        x + 70.0 * (y / 210.0 + s).sin() + 34.0 * (x / 330.0 + y / 170.0 + s * 2.0).sin(),
        y + 46.0 * (x / 260.0 + s * 1.7).sin() + 24.0 * (x / 140.0 - y / 300.0 + s).sin(),
    )
}

/// Every point of the grid, row by row.
fn grid() -> impl Iterator<Item = (f32, f32)> {
    (0..GRID_H).flat_map(|j| (0..GRID_W).map(move |i| ((i * CELL) as f32, (j * CELL) as f32)))
}

/// Soft light that follows a path round its corners, 0 to 1 on every grid point.
fn ribbon(shape: &Shape) -> Vec<f32> {
    const STEPS: usize = 14;
    let mut dabs: Vec<[f32; 4]> = Vec::with_capacity(shape.path.len() * STEPS);
    for pair in shape.path.windows(2) {
        dabs.extend((0..STEPS).map(|n| {
            let t = n as f32 / STEPS as f32;
            std::array::from_fn(|i| pair[0][i] + (pair[1][i] - pair[0][i]) * t)
        }));
    }
    dabs.extend(shape.path.last());
    let strongest = shape.path.iter().map(|p| p[3]).fold(0.0, f32::max);

    let mut soft_top = 0.0_f32;
    let mut light: Vec<(f32, f32)> = grid()
        .map(|(x, y)| {
            let (x, y) = warp(x, y, shape.seed);
            let (mut top, mut soft) = (0.0_f32, 0.0_f32);
            for [px, py, width, strength] in &dabs {
                let width = width * 1.45;
                let far = (x - px).powi(2) + (y - py).powi(2);
                let g = strength * (-far / (2.0 * width * width)).exp();
                top = top.max(g);
                soft += g;
            }
            soft_top = soft_top.max(soft);
            (top, soft)
        })
        .collect();
    let mut full = 0.0_f32;
    for ((_, y), (top, soft)) in grid().zip(&mut light) {
        *top = 0.55 * *top + 0.45 * *soft / soft_top * strongest;
        if y < SPACE_H && (!shape.below_video || y >= 630.0) {
            full = full.max(*top);
        }
    }
    light.iter().map(|(v, _)| smooth(v / full)).collect()
}

fn ramp_color(ramp: &[[f32; 3]; 4], v: f32) -> [f32; 3] {
    for i in 1..4 {
        if v <= RAMP_STOPS[i] {
            let t = (v - RAMP_STOPS[i - 1]) / (RAMP_STOPS[i] - RAMP_STOPS[i - 1]);
            return blend(ramp[i - 1], ramp[i], t.max(0.0));
        }
    }
    ramp[3]
}

/// How far the neighboring color takes over, 0 to 1.
fn drift(x: f32, y: f32, seed: f32) -> f32 {
    let (x, y) = warp(x, y, seed + 1.0);
    smooth(((x / 390.0 + seed).sin() + (y / 300.0 - x / 700.0 + seed * 1.3).cos() + 2.0) / 4.0)
}

/// The mood's light on every grid point, in linear color.
fn field(mood: Mood, light: bool) -> Vec<[f32; 3]> {
    let Some(shape) = shape(mood, light) else {
        return vec![linear(if light { 0xeceeed } else { 0x0c0d0e }); GRID_W * GRID_H];
    };
    let [near, far] = if light { shape.light } else { shape.dark }.map(|ramp| ramp.map(linear));
    let gain = if light { 1.0 } else { shape.gain };
    let air = match mood {
        Mood::Home | Mood::Line | Mood::Tools if !light => linear(HOME_AIR).map(|v| v * 0.62),
        _ => [0.0; 3],
    };
    grid()
        .zip(ribbon(&shape))
        .map(|((x, y), v)| {
            let color = blend(
                ramp_color(&near, v),
                ramp_color(&far, v),
                drift(x, y, shape.seed),
            );
            std::array::from_fn(|i| color[i] * gain + air[i])
        })
        .collect()
}

/// Adds the video's color around it, or, for Play, all over.
fn spill(colors: &mut [[f32; 3]], key: &FieldKey) {
    let Some((rgb, place)) = key.spill else {
        return;
    };
    let mut tint = linear_rgb(rgb);
    let mut amount = 1.0;
    if key.light {
        // On the light theme only the hue reaches the field, never the picture's darkness: a
        // dark picture gives little of it instead of washing the field to white.
        let top = tint.iter().copied().fold(0.0, f32::max);
        if top < 0.004 {
            return;
        }
        amount = smooth(top / 0.08);
        tint = tint.map(|v| 0.5 + 0.5 * v / top);
    } else {
        // A bright video must not take white words in a box under 7:1.
        let bright = luminance(tint);
        let most = 0.11;
        if bright > most {
            tint = tint.map(|v| v * most / bright);
        }
    }
    let [left, top, right, bottom] = place.map(|v| f32::from(v) / 100.0);
    for ((x, y), color) in grid().zip(colors) {
        if key.mood == Mood::Play {
            let across = 0.8 + 0.2 * drift(x, y, 3.9);
            let glow = across * (0.45 + 0.55 * (-((y - 470.0) / 360.0).powi(2)).exp());
            *color = if key.light {
                blend(*color, tint, 0.5 * glow * amount)
            } else {
                std::array::from_fn(|i| color[i] * 0.5 + tint[i] * 0.42 * glow)
            };
            continue;
        }
        let past_side = (left * SPACE_W - x).max(x - right * SPACE_W).max(0.0);
        let past_end = (top * SPACE_H - y).max(y - bottom * SPACE_H).max(0.0);
        let near = 1.0 - smoother(past_side.hypot(past_end) / 190.0);
        *color = if key.light {
            blend(*color, tint, near * 0.3 * amount)
        } else {
            std::array::from_fn(|i| tint[i] * near * 0.36 + color[i] * (1.0 - near * 0.86))
        };
    }
}

/// Fixed grain of about one level, the same on every picture: dark ramps show no bands, and the
/// grain holds still while two pictures cross-fade.
fn grain(x: usize, y: usize) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x9e37_79b1) ^ (y as u32).wrapping_mul(0x85eb_ca77);
    h = (h ^ (h >> 15)).wrapping_mul(0x2c1b_3c6d);
    h = (h ^ (h >> 12)).wrapping_mul(0x297a_2d39);
    h ^= h >> 15;
    let sum: u32 = h.to_le_bytes().iter().map(|b| u32::from(*b)).sum();
    // Four even spreads of 0..255 add up to a near bell shape, 147 wide.
    (sum as f32 - 510.0) / 147.0 * 1.2
}

/// One field picture as opaque BGRA pixels, `FIELD_W` by `FIELD_H`.
fn paint(key: &FieldKey) -> Vec<u8> {
    let mut colors = field(key.mood, key.light);
    spill(&mut colors, key);
    // Encoded before the blend: the blend then needs no power function for each pixel.
    let levels: Vec<[f32; 3]> = colors
        .iter()
        .map(|c| [c[2], c[1], c[0]].map(|v| 255.0 * v.clamp(0.0, 1.0).powf(1.0 / 2.2)))
        .collect();
    let mut out = Vec::with_capacity(FIELD_W * FIELD_H * 4);
    let across = SPACE_W / FIELD_W as f32 / CELL as f32;
    let down = SPACE_H / FIELD_H as f32 / CELL as f32;
    let mut row = vec![[0.0_f32; 3]; GRID_W];
    for y in 0..FIELD_H {
        let v = (y as f32 + 0.5) * down;
        let j = (v as usize).min(GRID_H - 2);
        for (i, cell) in row.iter_mut().enumerate() {
            let above = levels[j * GRID_W + i];
            *cell = blend(above, levels[(j + 1) * GRID_W + i], v - j as f32);
        }
        for x in 0..FIELD_W {
            let u = (x as f32 + 0.5) * across;
            let i = (u as usize).min(GRID_W - 2);
            let noise = grain(x, y);
            let [b, g, r] = blend(row[i], row[i + 1], u - i as f32)
                .map(|v| (v + noise).round().clamp(0.0, 255.0) as u8);
            out.extend_from_slice(&[b, g, r, 255]);
        }
    }
    out
}

fn field_image(key: &FieldKey) -> Arc<RenderImage> {
    let pixels = RgbaImage::from_raw(FIELD_W as u32, FIELD_H as u32, paint(key))
        .expect("paint fills the picture");
    Arc::new(RenderImage::new(smallvec![Frame::new(pixels)]))
}

/// Things fading in one above the other. The lowest one is always whole; a change adds on top of
/// whatever shows, so it never jumps.
struct FadeStack<T> {
    items: Vec<(T, Option<Instant>)>,
}

impl<T> FadeStack<T> {
    fn full(&self) -> bool {
        self.items.len() >= MAX_LAYERS
    }

    fn top(&self) -> Option<&T> {
        self.items.last().map(|(item, _)| item)
    }

    /// Adds `item` above the rest; the first one shows at once.
    fn push(&mut self, item: T, now: Instant) {
        let from = (!self.items.is_empty()).then_some(now);
        self.items.push((item, from));
    }

    /// Drops what a whole item covers.
    fn settle(&mut self, now: Instant, length: Duration) {
        let whole = self
            .items
            .iter()
            .rposition(|(_, from)| from.is_none_or(|from| now.duration_since(from) >= length));
        if let Some(whole) = whole {
            self.items.drain(..whole);
            self.items[0].1 = None;
        }
    }

    fn running(&self) -> bool {
        self.items.len() > 1
    }

    /// Each item from the back to the front with its opacity.
    fn shown(&self, now: Instant, length: Duration) -> impl Iterator<Item = (&T, f32)> {
        self.items.iter().map(move |(item, from)| {
            let alpha = from.map_or(1.0, |from| {
                let age = now.duration_since(from).as_secs_f32();
                LIGHT_EASE.sample(age / length.as_secs_f32().max(0.001))
            });
            (item, alpha)
        })
    }
}

type FieldPicture = (FieldKey, Arc<RenderImage>);

/// Where the light starts to show over Home's moving picture and where it is strongest (from the
/// top, 0 to 1), and how much of the picture it covers there.
const VEIL_FROM: f32 = 0.3;
const VEIL_FULL: f32 = 0.78;
const VEIL_MOST: f32 = 1.0;
/// How much of the light lies over the whole picture while the projects stand in a row.
const FLOOD_MOST: f32 = 0.68;

/// How much the light covers Home's backdrop at `down` (0 the top, 1 the bottom).
pub(crate) fn veil_at(down: f32) -> f32 {
    let t = ((down - VEIL_FROM) / (VEIL_FULL - VEIL_FROM)).clamp(0.0, 1.0);
    VEIL_MOST * t * t * (3.0 - 2.0 * t)
}

/// `image` clear at the top and more and more solid toward the bottom.
fn veiled(image: &RenderImage) -> Option<Arc<RenderImage>> {
    let size = image.size(0);
    let (w, h) = (size.width.0 as u32, size.height.0 as u32);
    let mut bgra = image.as_bytes(0)?.to_vec();
    for (y, row) in bgra.chunks_exact_mut(w as usize * 4).enumerate() {
        let down = (y as f32 + 0.5) / h as f32;
        let alpha = veil_at(down);
        for pixel in row.as_chunks_mut::<4>().0 {
            pixel[3] = (f32::from(pixel[3]) * alpha).round() as u8;
        }
    }
    crate::shell::bgra_to_render_image(w, h, bgra)
}

thread_local! {
    /// The pictures of the light that show now and how strong each is, for `soft_edge`.
    static ON_SCREEN: RefCell<Vec<(Arc<RenderImage>, f32)>> = const { RefCell::new(Vec::new()) };
}

/// The side of a box where its content fades out.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Top,
    Bottom,
    Left,
}

/// The light once more over the last `depth` points of a box at `edge`, stronger toward it: what
/// scrolls under it fades out instead of being cut. Put it last in a `relative` box. It takes no
/// clicks. `strength` (0 to 1) is 0 where nothing is hidden behind the edge.
pub fn soft_edge(edge: Edge, depth: f32, strength: f32) -> Div {
    const STEPS: usize = 14;
    let across = div().absolute();
    let mut strip = match edge {
        Edge::Top => across.top_0().left_0().right_0().h(px(depth)),
        Edge::Bottom => across.bottom_0().left_0().right_0().h(px(depth)),
        Edge::Left => across.left_0().top_0().bottom_0().w(px(depth)),
    };
    if strength <= 0.004 {
        return strip;
    }
    let step = depth / STEPS as f32;
    let shown = ON_SCREEN.with_borrow(Vec::clone);
    for index in 0..STEPS {
        // 1 at the edge, 0 inside.
        let near = 1.0 - (index as f32 + 0.5) / STEPS as f32;
        let part = div()
            .absolute()
            .opacity(near * near * (3.0 - 2.0 * near) * strength.min(1.0));
        let at = px(index as f32 * step);
        let part = match edge {
            Edge::Top => part.left_0().right_0().top(at).h(px(step)),
            Edge::Bottom => part.left_0().right_0().bottom(at).h(px(step)),
            Edge::Left => part.top_0().bottom_0().left(at).w(px(step)),
        };
        strip = strip.child(part.children(shown.iter().map(light_here)));
    }
    strip
}

/// A box that shows the part of the light behind the window that lies there.
pub fn patch() -> Div {
    let shown = ON_SCREEN.with_borrow(Vec::clone);
    div().absolute().children(shown.iter().map(light_here))
}

fn light_here((image, alpha): &(Arc<RenderImage>, f32)) -> Div {
    let image = image.clone();
    div().absolute().inset_0().opacity(*alpha).child(
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let whole = Bounds {
                    origin: gpui::Point::default(),
                    size: window.viewport_size(),
                };
                let square = gpui::Corners::default();
                let _ = window.paint_image(bounds, whole, square, image, 0, false);
            },
        )
        .size_full(),
    )
}

/// The light behind the window: the mood asked for, the pictures kept, and the fade that runs.
pub struct LightField {
    mood: Mood,
    spill: Option<[u8; 3]>,
    stage: StageRect,
    /// The newest used last.
    kept: Vec<FieldPicture>,
    stack: FadeStack<FieldPicture>,
    /// The picture being drawn, one at a time.
    job: Option<Task<()>>,
    drawn: Arc<Mutex<Option<FieldPicture>>>,
    /// Copies for `veil`, one for each picture on screen.
    veils: Vec<(FieldKey, Option<Arc<RenderImage>>)>,
    /// How far the light is up: 1, except in the app's first second (`rise_from_dark`).
    up: SoftValue,
}

impl Default for LightField {
    fn default() -> Self {
        Self::new()
    }
}

impl LightField {
    pub fn new() -> Self {
        Self {
            mood: Mood::Home,
            spill: None,
            stage: StageRect::default(),
            kept: Vec::new(),
            stack: FadeStack { items: Vec::new() },
            job: None,
            drawn: Arc::default(),
            veils: Vec::new(),
            up: SoftValue::fade(1.0, LIGHT_FADE),
        }
    }

    /// The same light again, clear at the top and nearly solid at the bottom: drawn over a moving
    /// picture that has no see-through part, it looks as if that picture fades out into the
    /// light. It makes a copy only when the light changes. `flood` (0 to 1) lets the light over
    /// the whole picture.
    pub fn veil(
        &mut self,
        flood: f32,
        reduce_motion: bool,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> AnyElement {
        let length = if reduce_motion {
            REDUCED_FADE
        } else {
            LIGHT_FADE
        };
        let gone: Vec<_> = self
            .veils
            .extract_if(.., |(key, _)| {
                !self.stack.items.iter().any(|((k, _), _)| k == key)
            })
            .collect();
        for (_, image) in gone {
            if let Some(image) = image {
                cx.drop_image(image, Some(window));
            }
        }
        for ((key, image), _) in &self.stack.items {
            if !self.veils.iter().any(|(k, _)| k == key) {
                self.veils.push((*key, veiled(image)));
            }
        }
        let veils = &self.veils;
        let flood = FLOOD_MOST * flood.clamp(0.0, 1.0);
        let whole = (flood > 0.01).then(|| {
            div()
                .absolute()
                .inset_0()
                .size_full()
                .opacity(flood)
                .children(self.stack.shown(crate::motion::now(), length).map(
                    |((_, image), alpha)| {
                        div()
                            .absolute()
                            .inset_0()
                            .size_full()
                            .opacity(alpha)
                            .child(img(image.clone()).size_full().object_fit(ObjectFit::Fill))
                    },
                ))
        });
        div()
            .absolute()
            .inset_0()
            .size_full()
            .children(whole)
            .children(self.stack.shown(crate::motion::now(), length).filter_map(
                |((key, _), alpha)| {
                    let (_, image) = veils.iter().find(|(k, _)| k == key)?;
                    Some(
                        div()
                            .absolute()
                            .inset_0()
                            .size_full()
                            .opacity(alpha)
                            .child(img(image.clone()?).size_full().object_fit(ObjectFit::Fill)),
                    )
                },
            ))
            .into_any_element()
    }

    /// Starts in the dark and comes up over `LIGHT_FADE` from the first drawn frame. For the
    /// app's own window as it opens, once.
    pub fn rise_from_dark(&mut self) {
        self.up.snap(0.0);
        self.up.set(1.0, crate::motion::now());
    }

    /// The mood `layer` shows next. The same mood again changes nothing.
    pub fn set_mood(&mut self, mood: Mood) {
        self.mood = mood;
    }

    /// The video's own color (`spill_color` of its shown frame), or `None` with no video. A shift
    /// of one step keeps the color, so a frame on the line between two steps does not flicker.
    pub fn set_spill(&mut self, rgb: Option<[u8; 3]>) {
        if let (Some(old), Some(new)) = (self.spill, rgb)
            && old
                .iter()
                .zip(new)
                .all(|(a, b)| a.abs_diff(b) <= SPILL_STEP)
        {
            return;
        }
        self.spill = rgb;
    }

    /// Where the video sits when the layout is at rest.
    pub fn set_stage(&mut self, stage: StageRect) {
        self.stage = stage;
    }

    /// The light over the full window: the root's first child. Call it on every draw; it asks for
    /// frames only while it fades, and redraws the view `cx` belongs to when a picture is ready.
    pub fn layer<V: 'static>(
        &mut self,
        theme: &KinoTheme,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> AnyElement {
        let light = theme.mode == ThemeMode::Light;
        let wanted = FieldKey::new(self.mood, light, self.spill, self.stage);
        let length = if motion_reduced(cx) {
            REDUCED_FADE
        } else {
            LIGHT_FADE
        };
        let now = crate::motion::now();

        let drawn = self
            .drawn
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(picture) = drawn {
            self.job = None;
            self.kept.push(picture);
        }
        self.stack.settle(now, length);
        if self
            .stack
            .top()
            .is_some_and(|(key, _)| key.light != wanted.light)
        {
            // Dark and light change at once: the shell's own wipe is the move, and text in the
            // new ink must not wait on the old field.
            self.stack.items.clear();
            if let Some(at) = self.kept.iter().position(|(key, _)| *key == wanted) {
                self.stack.push(self.kept[at].clone(), now);
            }
        }
        if self.stack.top().is_none_or(|(key, _)| *key != wanted) {
            if let Some(at) = self.kept.iter().position(|(key, _)| *key == wanted) {
                if !self.stack.full() {
                    let picture = self.kept.remove(at);
                    self.kept.push(picture.clone());
                    self.stack.push(picture, now);
                }
            } else if self.stack.top().is_none() {
                // The very first picture is drawn here, so the window never opens on bare black.
                let picture = (wanted, field_image(&wanted));
                self.kept.push(picture.clone());
                self.stack.push(picture, now);
            } else if self.job.is_none() {
                self.job = Some(self.draw_behind(wanted, cx));
            }
        }
        for old in self.surplus() {
            cx.drop_image(old, Some(window));
        }
        if self.stack.running() {
            window.request_animation_frame();
        }

        let up = self.up.sample(window, motion_reduced(cx));
        ON_SCREEN.with_borrow_mut(|shown| {
            shown.clear();
            shown.extend(
                (self.stack.shown(now, length)).map(|((_, image), alpha)| (image.clone(), alpha)),
            );
        });
        div()
            .absolute()
            .inset_0()
            .size_full()
            .opacity(up.clamp(0.0, 1.0))
            .children(self.stack.shown(now, length).map(|((_, image), alpha)| {
                div()
                    .absolute()
                    .inset_0()
                    .size_full()
                    .opacity(alpha)
                    .child(img(image.clone()).size_full().object_fit(ObjectFit::Fill))
            }))
            .into_any_element()
    }

    /// Draws a picture off the main thread, then redraws the view.
    fn draw_behind<V: 'static>(&self, key: FieldKey, cx: &Context<V>) -> Task<()> {
        let drawn = self.drawn.clone();
        let work = cx
            .background_executor()
            .spawn(async move { field_image(&key) });
        cx.spawn(async move |view, cx| {
            let image = work.await;
            *drawn.lock().unwrap_or_else(PoisonError::into_inner) = Some((key, image));
            view.update(cx, |_, cx| cx.notify()).ok();
        })
    }

    /// Takes out the oldest pictures over the limit that are not on screen.
    fn surplus(&mut self) -> Vec<Arc<RenderImage>> {
        let mut out = Vec::new();
        while self.kept.len() > KEPT {
            let free = self
                .kept
                .iter()
                .position(|(key, _)| !self.stack.items.iter().any(|((k, _), _)| k == key));
            let Some(free) = free else { break };
            out.push(self.kept.remove(free).1);
        }
        out
    }
}

/// The step `spill_color` rounds to.
const SPILL_STEP: u8 = 16;

/// The average color of a frame's right and bottom edge, in steps of 16 levels. Reads under 800
/// pixels whatever the frame's size.
pub fn spill_color(rgba: &[u8], w: usize, h: usize) -> [u8; 3] {
    const ALONG: usize = 64;
    const DEEP: usize = 6;
    if w == 0 || h == 0 || rgba.len() < w * h * 4 {
        return [0; 3];
    }
    let depth = (w as f32 * SPILL_DEEP).min(h as f32).max(1.0) as usize;
    let mut sum = [0.0_f32; 3];
    let mut add = |x: usize, y: usize| {
        let at = (y.min(h - 1) * w + x.min(w - 1)) * 4;
        for (total, v) in sum.iter_mut().zip(&rgba[at..at + 3]) {
            // Squares stand in for linear light.
            *total += f32::from(*v) * f32::from(*v);
        }
    };
    for a in 0..ALONG {
        for d in 0..DEEP {
            let back = (d * depth + depth / 2) / DEEP;
            add((w - 1).saturating_sub(back), (a * h + h / 2) / ALONG);
            add((a * w + w / 2) / ALONG, (h - 1).saturating_sub(back));
        }
    }
    let count = (2 * ALONG * DEEP) as f32;
    sum.map(|v| {
        let step = f32::from(SPILL_STEP);
        (((v / count).sqrt() / step).round() * step) as u8
    })
}

/// How far the lower part of a frame has faded, for the saved film: its words stand on the light
/// there. Everywhere else a frame is always whole. In steps of 1/24, so a film that settles makes
/// a few pictures and not one per frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StageFade {
    /// 0 = whole, `StageFade::STEPS` = the saved film.
    pub foot: u8,
}

impl StageFade {
    pub const STEPS: u8 = 24;

    /// The step for a share of 0 to 1.
    pub fn step(share: f32) -> u8 {
        (share.clamp(0.0, 1.0) * f32::from(Self::STEPS)).round() as u8
    }

    /// Fades the lower part of `rgba` (any order, alpha last).
    pub fn apply(self, rgba: &mut [u8], w: usize, h: usize) {
        if self.foot == 0 || w == 0 || h == 0 || rgba.len() < w * h * 4 {
            return;
        }
        let foot = f32::from(self.foot) / f32::from(Self::STEPS);
        let rows = h as f32;
        let clear = rows * (1.0 - 0.23 * foot);
        let whole = rows * (1.0 - 0.41 * foot);
        for y in (whole as usize)..h {
            let k = smoother(((clear - y as f32 - 0.5) / (clear - whole).max(1.0)).clamp(0.0, 1.0));
            fade_row(rgba, w, y, (k * 255.0).round() as u8);
        }
    }
}

/// Longest side of a glow picture. Over 512 px, like `FIELD_W`, for the same reason.
const GLOW_LONG: usize = 560;
/// How far a glow reaches past the picture, as a part of the picture's longer side.
const GLOW_REACH: f32 = 0.056;
/// How strong it is right at the frame: under 1, so where the frame ends stays clear.
const GLOW_NEAR: f32 = 0.62;
/// How much of its strength a white edge's light loses.
const GLOW_TAMED: f32 = 0.6;

/// The soft light around a frame: the blurred colors of its own edges, carried outward and fading
/// to nothing, so the whole frame shows and nothing hard surrounds it. The middle, where the frame
/// stands, is empty. Lay it out as `glow_rect` says.
pub struct Glow {
    pub width: usize,
    pub height: usize,
    /// In the frame's own channel order, straight alpha.
    pub pixels: Vec<u8>,
}

/// Where the glow of a picture at `[x, y, w, h]` goes.
pub fn glow_rect([x, y, w, h]: [f32; 4]) -> [f32; 4] {
    let reach = w.max(h) * GLOW_REACH;
    [x - reach, y - reach, w + 2.0 * reach, h + 2.0 * reach]
}

impl Glow {
    /// Reads only the frame's outermost pixels and writes only the band around it.
    pub fn around(frame: &[u8], w: usize, h: usize) -> Option<Self> {
        if w == 0 || h == 0 || frame.len() < w * h * 4 {
            return None;
        }
        let scale = GLOW_LONG as f32 / (w.max(h) as f32 * (1.0 + 2.0 * GLOW_REACH));
        let reach = w.max(h) as f32 * GLOW_REACH * scale;
        let (across, down) = (w as f32 * scale, h as f32 * scale);
        let width = (across + 2.0 * reach).round() as usize;
        let height = (down + 2.0 * reach).round() as usize;
        // One color for each glow pixel along a side: the mean of what lies under it, a little
        // way into the frame.
        let deep = (w.min(h) / 24).max(1);
        let step = (deep / 6).max(1);
        let side = |count: usize, along: usize, at: &dyn Fn(usize, usize) -> usize| {
            let mut line = Vec::with_capacity(count);
            for i in 0..count {
                let from = i * along / count;
                let to = ((i + 1) * along / count).clamp(from + 1, along.max(from + 1));
                let mut sum = [0.0_f32; 3];
                for a in from..to {
                    for d in (0..deep).step_by(step) {
                        let px = at(a.min(along - 1), d) * 4;
                        for (total, v) in sum.iter_mut().zip(&frame[px..px + 3]) {
                            *total += f32::from(*v);
                        }
                    }
                }
                line.push(sum.map(|v| v / ((to - from) * deep.div_ceil(step)) as f32));
            }
            // Twice, so no step in the frame is seen as one in its light.
            soften(&soften(&line, reach as usize), reach as usize)
        };
        let (cols, rows) = (across.round() as usize, down.round() as usize);
        let top = side(cols, w, &|a, d| d.min(h - 1) * w + a);
        let bottom = side(cols, w, &|a, d| (h - 1 - d.min(h - 1)) * w + a);
        let left = side(rows, h, &|a, d| a * w + d.min(w - 1));
        let right = side(rows, h, &|a, d| a * w + w - 1 - d.min(w - 1));

        let mut pixels = vec![0_u8; width * height * 4];
        for y in 0..height {
            // Distance past the frame's side, below zero inside it.
            let v = y as f32 + 0.5 - reach;
            let past_y = (-v).max(v - down);
            let row = (v.max(0.0) as usize).min(rows - 1);
            for x in 0..width {
                let u = x as f32 + 0.5 - reach;
                let past_x = (-u).max(u - across);
                // One pixel stays under the frame's edge, so no gap shows between the two.
                if past_x < -1.5 && past_y < -1.5 {
                    continue;
                }
                let far = past_x.max(0.0).hypot(past_y.max(0.0)) / reach;
                let alpha = GLOW_NEAR * (1.0 - far).max(0.0).powf(GLOW_FALL);
                let col = (u.max(0.0) as usize).min(cols - 1);
                let flat = if v < down * 0.5 {
                    top[col]
                } else {
                    bottom[col]
                };
                let tall = if u < across * 0.5 {
                    left[row]
                } else {
                    right[row]
                };
                // At a corner the two sides meet: each counts by how near it is.
                let (a, b) = (past_x.max(0.0) + 0.5, past_y.max(0.0) + 0.5);
                let color = if past_x > 0.0 && past_y > 0.0 {
                    blend(flat, tall, a / (a + b))
                } else if past_x > past_y {
                    tall
                } else {
                    flat
                };
                // A white frame would light the room like a lamp: bright edges glow less.
                let bright = luminance(color) / 255.0;
                let alpha = alpha * (1.0 - GLOW_TAMED * bright);
                let at = (y * width + x) * 4;
                for (to, from) in pixels[at..at + 3].iter_mut().zip(color) {
                    *to = from.round() as u8;
                }
                pixels[at + 3] = (alpha * 255.0).round() as u8;
            }
        }
        Some(Self {
            width,
            height,
            pixels,
        })
    }
}

/// How fast a glow falls: higher keeps it closer to the frame.
const GLOW_FALL: f32 = 2.0;

/// Each color averaged with `around` of its neighbors on both sides.
fn soften(line: &[[f32; 3]], around: usize) -> Vec<[f32; 3]> {
    (0..line.len())
        .map(|i| {
            let near = &line[i.saturating_sub(around)..(i + around + 1).min(line.len())];
            let mut sum = [0.0_f32; 3];
            for color in near {
                for (total, v) in sum.iter_mut().zip(color) {
                    *total += v;
                }
            }
            sum.map(|v| v / near.len() as f32)
        })
        .collect()
}

fn fade_row(rgba: &mut [u8], w: usize, y: usize, k: u8) {
    for px in rgba[y * w * 4..(y + 1) * w * 4].as_chunks_mut::<4>().0 {
        px[3] = scale_alpha(px[3], k);
    }
}

/// `alpha * k / 255`, rounded.
fn scale_alpha(alpha: u8, k: u8) -> u8 {
    let v = u16::from(alpha) * u16::from(k) + 128;
    ((v + (v >> 8)) >> 8) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{ActiveRender, RenderDoneCard, SettingsSection, WorkStep};
    use kino_agent::swarm::{SwarmSession, SwarmWorkerState};

    fn key(mood: Mood, light: bool, spill: Option<[u8; 3]>) -> FieldKey {
        FieldKey::new(mood, light, spill, StageRect::default())
    }

    /// Contrast of `ink` on the field color `spot` with boxes of `fills` in between, one on the
    /// other. The graphics card mixes a box in as encoded values, so this does too.
    fn contrast_on(spot: [f32; 3], fills: &[gpui::Hsla], ink: gpui::Hsla) -> f32 {
        let over = |under: [f32; 3], top: &gpui::Hsla| {
            let c = top.to_rgb();
            blend(under, [c.r, c.g, c.b], c.a)
        };
        let light = |c: [f32; 3]| luminance(c.map(|v| v.powf(2.2))) + 0.05;
        let bare = spot.map(|v| v.clamp(0.0, 1.0).powf(1.0 / 2.2));
        let paper = fills.iter().fold(bare, over);
        let (a, b) = (light(paper), light(over(paper, &ink)));
        a.max(b) / a.min(b)
    }

    /// Every mood, in both themes, over any video, on the bare field and in every box that holds
    /// words, also with macOS "Increase contrast" and "Reduce transparency".
    #[test]
    fn text_keeps_its_contrast_on_every_mood_whatever_the_video_shows() {
        let mut low = Vec::new();
        for (mood, light) in Mood::ALL.into_iter().flat_map(|m| [(m, false), (m, true)]) {
            let mode = if light {
                ThemeMode::Light
            } else {
                ThemeMode::Dark
            };
            let bare = field(mood, light);
            for video in [None, Some([240; 3]), Some([240, 32, 16]), Some([0; 3])] {
                let mut colors = bare.clone();
                spill(&mut colors, &key(mood, light, video));
                // The spot where the theme's ink stands out least: the brightest one behind
                // white words, the darkest one behind black words.
                let spot = colors
                    .into_iter()
                    .map(|c| (luminance(c) * if light { -1.0 } else { 1.0 }, c))
                    .max_by(|a, b| a.0.total_cmp(&b.0))
                    .expect("a field")
                    .1;
                for (solid, strong) in [(false, false), (false, true), (true, false)] {
                    let theme = KinoTheme::for_mode(mode, solid).with_contrast(strong);
                    let boxes = theme.boxes;
                    let marker = crate::cinema::marker_fill(
                        gpui::rgb(crate::cinema::REST_GLOW).into(),
                        &theme,
                    );
                    let stacks: [(&str, &[gpui::Hsla]); 7] = [
                        ("field", &[]),
                        ("soft", &[boxes.soft]),
                        ("shade", &[boxes.shade]),
                        ("veil", &[boxes.veil]),
                        ("marker", &[boxes.shade, marker]),
                        ("bubble", &[boxes.bubble]),
                        ("sheet", &[boxes.sheet]),
                    ];
                    for (name, fills) in stacks {
                        let contrast = contrast_on(spot, fills, theme.fg0);
                        if contrast < 7.0 {
                            low.push(format!(
                                "{mood:?} {mode:?} {video:?} {name} solid={solid} strong={strong}: {contrast:.2}"
                            ));
                        }
                    }
                }
            }
        }
        // Controls straight on a film, over its whitest and its blackest spot.
        for (mode, spot) in [ThemeMode::Dark, ThemeMode::Light]
            .into_iter()
            .flat_map(|m| [(m, [0.0; 3]), (m, [1.0; 3])])
        {
            let theme = KinoTheme::for_mode(mode, false).over_picture();
            let contrast = contrast_on(spot, &[theme.boxes.soft], theme.fg0);
            if contrast < 7.0 {
                low.push(format!("{mode:?} on a film {spot:?}: {contrast:.2}"));
            }
        }
        assert!(low.is_empty(), "text under 7:1:\n{}", low.join("\n"));
    }

    #[test]
    fn the_mood_follows_what_the_app_really_does() {
        type Case = (&'static str, Mood, fn(&mut AppState));
        fn step(s: &mut AppState, words: &str, done: bool) {
            s.voice.working = true;
            s.live_steps.push(WorkStep {
                summary: words.into(),
                done,
                ..Default::default()
            });
        }
        let cases: [Case; 17] = [
            ("idle with a cut", Mood::Done, |_| {}),
            ("settings", Mood::Set, |s| {
                s.screen = AppScreen::Settings(SettingsSection::General);
            }),
            ("home", Mood::Home, |s| s.stage_mode = StageMode::NewVideo),
            ("home with projects open", Mood::Line, |s| {
                s.stage_mode = StageMode::NewVideo;
                s.home_vault_open = true;
            }),
            ("no picture yet", Mood::Draft, |s| {
                s.layers.clear();
                step(s, "Editing", false);
            }),
            ("editing", Mood::Cut, |s| step(s, "Editing", false)),
            ("sound", Mood::Mix, |s| {
                step(s, "Measuring soundtrack", false);
            }),
            ("a finished sound step", Mood::Cut, |s| {
                step(s, "Soundtrack", true);
                step(s, "Editing", false);
            }),
            ("a team", Mood::Team, |s| {
                s.swarm_session = Some(swarm(SwarmWorkerStatus::Running));
            }),
            ("a team that failed", Mood::Stop, |s| {
                s.swarm_session = Some(swarm(SwarmWorkerStatus::Failed));
            }),
            ("paused", Mood::Wait, |s| {
                step(s, "Editing", false);
                s.held = true;
            }),
            ("a question", Mood::Wait, |s| {
                s.stage_mode = StageMode::Decision(DecisionKind::TryQuestion);
            }),
            ("a pick that plays", Mood::Pick, |s| {
                s.stage_mode = StageMode::Decision(DecisionKind::Pick);
                s.playing = true;
            }),
            ("saving", Mood::Save, |s| {
                s.voice.active_render = Some(ActiveRender {
                    format_label: "MP4".into(),
                    progress_pct: 4,
                    ..ActiveRender::default()
                });
            }),
            ("saved", Mood::Done, |s| {
                step(s, "Editing", false);
                s.render_done = Some(RenderDoneCard::new("/none.mp4".into(), None, None));
            }),
            ("the render failed", Mood::Stop, |s| {
                s.status_flash = Some("Render failed: disk full".into());
            }),
            ("playing", Mood::Play, |s| s.playing = true),
        ];
        for (name, mood, change) in cases {
            let mut state = AppState {
                playing: false,
                voice: Default::default(),
                live_steps: Vec::new(),
                needs_items: Vec::new(),
                notes_view: Default::default(),
                plan_progress: None,
                crew: Vec::new(),
                ..AppState::demo_populated()
            };
            change(&mut state);
            assert_eq!(mood_of(&state), mood, "{name}");
        }
    }

    #[test]
    fn a_mood_from_the_agent_has_to_last_before_it_shows() {
        let start = crate::motion::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut hold = MoodHold::default();
        assert_eq!(hold.step("a", Mood::Draft, at(0)), (Mood::Draft, None));
        // A gap between two steps never shows.
        assert_eq!(hold.step("a", Mood::Done, at(100)).0, Mood::Draft);
        assert_eq!(hold.step("a", Mood::Draft, at(400)), (Mood::Draft, None));
        assert_eq!(hold.step("a", Mood::Done, at(1100)).0, Mood::Draft);
        assert_eq!(hold.step("a", Mood::Done, at(2100)), (Mood::Done, None));
        // A question, and another project, show at once.
        assert_eq!(hold.step("a", Mood::Pick, at(2110)), (Mood::Pick, None));
        assert_eq!(hold.step("b", Mood::Cut, at(2120)), (Mood::Cut, None));
    }

    fn swarm(status: SwarmWorkerStatus) -> SwarmSession {
        let worker: SwarmWorkerState = serde_json::from_value(serde_json::json!({
            "spec": { "id": "w", "role": "Edit", "provider": "codex", "focus": "" },
            "agentName": "Agent 1",
            "status": status,
        }))
        .expect("worker");
        SwarmSession {
            id: "s".into(),
            project_id: "p".into(),
            goal: String::new(),
            created_at: String::new(),
            workers: vec![worker.clone(), worker],
        }
    }

    #[test]
    fn a_change_during_a_fade_goes_on_from_what_shows() {
        let (start, length) = (crate::motion::now(), LIGHT_FADE);
        // What a viewer sees: each item's own value, painted over the ones below.
        let seen = |stack: &FadeStack<f32>, now: Instant| {
            stack
                .shown(now, length)
                .fold(0.0, |under, (v, alpha)| under + (v - under) * alpha)
        };
        let mut stack = FadeStack { items: Vec::new() };
        stack.push(0.0, start);
        assert!(!stack.running(), "the first one shows at once");
        stack.push(1.0, start);
        let mid = start + length / 2;
        let before = seen(&stack, mid);
        assert!((0.2..0.95).contains(&before));
        stack.push(0.0, mid);
        assert!((seen(&stack, mid) - before).abs() < 1e-4, "no jump");
        // When the lower fade ends, only what it covered goes.
        let first_ends = start + length;
        let before = seen(&stack, first_ends);
        stack.settle(first_ends, length);
        assert_eq!(stack.items.len(), 2);
        assert!((seen(&stack, first_ends) - before).abs() < 1e-3);
        stack.settle(mid + length, length);
        assert!(!stack.running(), "no more frames");
        assert_eq!(stack.top(), Some(&0.0));
    }

    struct Backdrop(LightField);

    impl gpui::Render for Backdrop {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let light = self.0.layer(&KinoTheme::dark(), window, cx);
            div().size_full().relative().child(light)
        }
    }

    #[gpui::test]
    fn a_new_mood_is_drawn_behind_and_shown_by_itself(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| Backdrop(LightField::new()));
        // Each picture is drawn once: going back to Home uses the kept one.
        for (mood, kept) in [(Mood::Home, 1), (Mood::Cut, 2), (Mood::Home, 2)] {
            view.update(cx, |v, cx| {
                v.0.set_mood(mood);
                cx.notify();
            });
            cx.run_until_parked();
            view.read_with(cx, |v, _| {
                assert_eq!(v.0.stack.top().map(|(key, _)| key.mood), Some(mood));
                assert_eq!(v.0.kept.len(), kept);
                assert!(v.0.job.is_none());
            });
        }
    }

    #[test]
    fn small_color_changes_keep_the_spill() {
        let (w, h) = (320, 180);
        let frame = |right: [u8; 3]| -> Vec<u8> {
            (0..w * h)
                .flat_map(|_| [right[0], right[1], right[2], 255])
                .collect()
        };
        assert_eq!(spill_color(&frame([64, 32, 0]), w, h), [64, 32, 0]);
        let mut light = LightField::new();
        light.set_spill(Some(spill_color(&frame([72, 32, 0]), w, h)));
        let first = light.spill;
        light.set_spill(Some(spill_color(&frame([71, 33, 0]), w, h)));
        assert_eq!(light.spill, first, "one step is no change");
        light.set_spill(Some(spill_color(&frame([200, 33, 0]), w, h)));
        assert_ne!(light.spill, first);
    }

    #[test]
    fn a_glow_carries_the_frames_edge_color_outward_and_leaves_the_frame_alone() {
        let (w, h) = (320, 180);
        // Red on the left half, blue on the right.
        let frame: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                if i % w < w / 2 {
                    [200, 0, 0, 255]
                } else {
                    [0, 0, 200, 255]
                }
            })
            .collect();
        let glow = Glow::around(&frame, w, h).expect("a glow");
        let at = |x: usize, y: usize| {
            let i = (y * glow.width + x) * 4;
            <[u8; 4]>::try_from(&glow.pixels[i..i + 4]).expect("four")
        };
        let (mid_x, mid_y) = (glow.width / 2, glow.height / 2);
        assert_eq!(at(mid_x, mid_y)[3], 0, "nothing under the frame");
        let reach = (glow.width as f32 * GLOW_REACH / (1.0 + 2.0 * GLOW_REACH)) as usize;
        let near = at(reach - 1, mid_y);
        assert_eq!(near[..3], [200, 0, 0]);
        let full = GLOW_NEAR * 255.0;
        assert!(f32::from(near[3]) > full * 0.75, "strongest at the frame");
        assert_eq!(at(glow.width - reach, mid_y)[..3], [0, 0, 200]);
        assert!(f32::from(at(reach / 2, mid_y)[3]) < full * 0.4);
        assert_eq!(at(0, 0)[3], 0);
        assert!(
            at(0, mid_y)[3] < 2 && at(mid_x, 0)[3] < 2,
            "gone at its rim"
        );
    }

    #[test]
    fn a_frame_stays_whole_and_only_the_saved_film_loses_its_foot() {
        let (w, h) = (224, 126);
        let mut px = vec![255_u8; w * h * 4];
        StageFade::default().apply(&mut px, w, h);
        assert!(px.iter().all(|v| *v == 255));
        let foot = StageFade::STEPS;
        StageFade { foot }.apply(&mut px, w, h);
        assert_eq!(px[3], 255);
        assert_eq!(px[w * h * 4 - 1], 0);
    }

    /// Run by hand: `KINO_FIELD_OUT=<dir> cargo test -p kino-ui --lib light_field -- --ignored
    /// --nocapture` writes every mood as a PNG and prints times and contrasts.
    #[test]
    #[ignore = "writes pictures to look at"]
    fn write_every_mood() {
        let dir =
            std::path::PathBuf::from(std::env::var("KINO_FIELD_OUT").expect("KINO_FIELD_OUT"));
        std::fs::create_dir_all(&dir).expect("folder");
        for light in [false, true] {
            for mood in Mood::ALL {
                let key = key(mood, light, Some([16, 48, 32]));
                let began = Instant::now();
                let mut pixels = paint(&key);
                let took = began.elapsed();
                pixels
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .for_each(|p| p.swap(0, 2));
                let theme = if light { "light" } else { "dark" };
                let name = format!("{theme}-{mood:?}.png").to_lowercase();
                RgbaImage::from_raw(FIELD_W as u32, FIELD_H as u32, pixels)
                    .expect("size")
                    .save(dir.join(&name))
                    .expect("save");
                println!("{name}: {took:?}");
            }
        }
        let (w, h) = (1920, 1080);
        let frame = vec![200_u8; w * h * 4];
        let began = Instant::now();
        for _ in 0..50 {
            std::hint::black_box(Glow::around(&frame, w, h));
        }
        println!("Glow::around 1920x1080: {:?}", began.elapsed() / 50);
        let began = Instant::now();
        for _ in 0..50 {
            std::hint::black_box(spill_color(&frame, w, h));
        }
        println!("spill_color 1920x1080: {:?}", began.elapsed() / 50);
    }
}
