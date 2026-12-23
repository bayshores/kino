//! The one soft light behind the whole window: a cold glow on near-black (pale on the light theme).
//! Where it lies says what the edit is doing: low while an agent edits, at the side panel when it
//! is the person's turn. Only a problem gives it a color, a dark red.
//!
//! How it flows: `mood_of` reads the state, `LightField` asks a background task for that mood's
//! picture (drawn once, then kept), and `layer` paints it over the full window, fading each new
//! picture in above the ones already showing. No color of the video ever reaches it.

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

/// What one field picture depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FieldKey {
    mood: Mood,
    light: bool,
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
    /// Full strength is measured under the video only (from y 630 down).
    below_video: bool,
}

const RAMP_STOPS: [f32; 4] = [0.0, 0.35, 0.7, 1.0];

/// Silver light on near-black: barely there at its faintest, a cold gray at its strongest.
const COLD: [Ramp; 2] = [
    [0x06080b, 0x06090c, 0x080b10, 0x0a0f14],
    [0x06080b, 0x06080c, 0x07090d, 0x090c11],
];
const COLD_RED: [Ramp; 2] = [
    [0x06080b, 0x0d090c, 0x1a0b0f, 0x2c0e13],
    [0x06080b, 0x0a090d, 0x140b10, 0x210d13],
];
const PALE: [Ramp; 2] = [
    [0xf1f4f7, 0xe9eef3, 0xdde6ee, 0xcfdbe6],
    [0xf1f4f7, 0xebeff3, 0xe1e8ee, 0xd6dfe8],
];
const PALE_RED: [Ramp; 2] = [
    [0xf3f1f3, 0xf3e6e8, 0xf2d6d8, 0xf0c3c5],
    [0xf2f1f4, 0xf1e7ea, 0xeedadd, 0xebcacf],
];
/// What lies behind a film that plays: the plain ground, with no light on it.
const GROUND_DARK: u32 = 0x06080b;
const GROUND_LIGHT: u32 = 0xeef1f5;

/// Where the light of each mood lies. `None`: Play has none, so nothing pulls
/// the eye off the film.
fn shape(mood: Mood) -> Option<Shape> {
    let shape = |path, seed| Shape {
        path,
        seed,
        dark: COLD,
        light: PALE,
        below_video: false,
    };
    Some(match mood {
        Mood::Home => shape(
            &[
                [-60., 960., 150., 0.5],
                [420., 930., 150., 0.8],
                [760., 900., 170., 1.0],
                [1150., 930., 150., 0.75],
                [1500., 960., 140., 0.5],
            ],
            1.3,
        ),
        Mood::Line => shape(
            &[
                [-60., 560., 160., 0.45],
                [400., 520., 200., 0.75],
                [720., 500., 250., 1.0],
                [1040., 520., 200., 0.75],
                [1500., 560., 160., 0.45],
            ],
            1.3,
        ),
        Mood::Tools => shape(
            &[
                [-60., 960., 130., 0.3],
                [420., 640., 200., 0.7],
                [720., 600., 230., 1.0],
                [1050., 640., 200., 0.7],
                [1500., 960., 130., 0.3],
            ],
            1.3,
        ),
        Mood::Draft => shape(
            &[
                [60., 860., 110., 1.0],
                [420., 870., 110., 0.7],
                [900., 880., 90., 0.2],
                [1290., 600., 120., 0.3],
                [1290., 150., 150., 0.95],
            ],
            2.6,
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
            )
        },
        Mood::Stop => Shape {
            dark: COLD_RED,
            light: PALE_RED,
            ..shape(
                &[
                    [330., 960., 120., 0.12],
                    [1000., 900., 110., 0.25],
                    [1300., 840., 130., 0.4],
                    [1290., 330., 170., 1.0],
                    [1330., 90., 150., 0.6],
                ],
                3.3,
            )
        },
        Mood::Set => shape(
            &[
                [150., 900., 170., 0.35],
                [420., 560., 200., 0.35],
                [900., 420., 300., 1.0],
                [1250., 240., 230., 0.8],
            ],
            3.9,
        ),
        Mood::Play => return None,
    })
}

fn linear(hex: u32) -> [f32; 3] {
    [16, 8, 0].map(|shift| (((hex >> shift) & 0xff) as f32 / 255.0).powf(2.2))
}

#[cfg(test)]
fn luminance(c: [f32; 3]) -> f32 {
    c[0] * 0.2126 + c[1] * 0.7152 + c[2] * 0.0722
}

/// `a` moved toward `b` by `t`.
fn blend(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

fn smooth(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    v * v * (3.0 - 2.0 * v)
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
    let Some(shape) = shape(mood) else {
        let ground = if light { GROUND_LIGHT } else { GROUND_DARK };
        return vec![linear(ground); GRID_W * GRID_H];
    };
    let [near, far] = if light { shape.light } else { shape.dark }.map(|ramp| ramp.map(linear));
    grid()
        .zip(ribbon(&shape))
        .map(|((x, y), v)| {
            blend(
                ramp_color(&near, v),
                ramp_color(&far, v),
                drift(x, y, shape.seed),
            )
        })
        .collect()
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
    let colors = field(key.mood, key.light);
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
    let across = div().absolute();
    let mut strip = match edge {
        Edge::Top => across.top_0().left_0().right_0().h(px(depth)),
        Edge::Bottom => across.bottom_0().left_0().right_0().h(px(depth)),
        Edge::Left => across.left_0().top_0().bottom_0().w(px(depth)),
    };
    if strength <= 0.004 {
        return strip;
    }
    // Strips a whole number of points wide: with a part of one, rounding leaves lines between.
    let step = (depth / 24.0).round().max(1.0);
    let steps = (depth / step).round().max(1.0) as usize;
    let shown = ON_SCREEN.with_borrow(Vec::clone);
    for index in 0..steps {
        // 1 at the edge, 0 inside.
        let near = 1.0 - (index as f32 + 0.5) / steps as f32;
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

    /// The light over the full window: the root's first child. Call it on every draw; it asks for
    /// frames only while it fades, and redraws the view `cx` belongs to when a picture is ready.
    pub fn layer<V: 'static>(
        &mut self,
        theme: &KinoTheme,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> AnyElement {
        let light = theme.mode == ThemeMode::Light;
        let wanted = FieldKey {
            mood: self.mood,
            light,
        };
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{ActiveRender, OpenVideo, RenderDoneCard, SettingsSection, WorkStep};
    use kino_agent::swarm::{SwarmSession, SwarmWorkerState};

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

    /// Every mood, in both themes, on the bare field and in every box that holds
    /// words, also with macOS "Increase contrast" and "Reduce transparency".
    #[test]
    fn text_keeps_its_contrast_on_every_mood() {
        let mut low = Vec::new();
        for (mood, light) in Mood::ALL.into_iter().flat_map(|m| [(m, false), (m, true)]) {
            let mode = if light {
                ThemeMode::Light
            } else {
                ThemeMode::Dark
            };
            let colors = field(mood, light);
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
                let marker = crate::cinema::marker_fill(crate::cinema::rest_glow(&theme), &theme);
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
                            "{mood:?} {mode:?} {name} solid={solid} strong={strong}: {contrast:.2}"
                        ));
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
            let mut state = AppState::demo_populated();
            state.needs_items.clear();
            state.crew.clear();
            state.video = OpenVideo {
                playing: false,
                voice: Default::default(),
                live_steps: Vec::new(),
                notes_view: Default::default(),
                plan_progress: None,
                ..state.video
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
                let key = FieldKey { mood, light };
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
    }
}
