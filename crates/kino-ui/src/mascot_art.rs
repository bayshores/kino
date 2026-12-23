//! The drawings of the three agent mascots: small pixel grids and the shapes made from them.
//! `mascots` decides which drawing shows when. A drawing is whole cells only, and every cell is
//! `(cells from the middle, cells above the ground)`.
//!
//! Claude's and Codex's mascots are redrawn after their owners' (see `assets/agents/CREDITS.md`).
//! Antigravity has none, so its creature is kino's own: the arch of its logo with eyes, which can
//! melt and stand up again as a copy of one of the others.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

/// Claude's body. `Turn`, `StepA`, `StepB` and `Duck` look to the right.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Claude {
    Stand,
    /// Standing with its eyes shut.
    Shut,
    Crouch,
    Turn,
    StepA,
    StepB,
    Duck,
    /// One arm up.
    Raise,
    /// The same, one cell lower: the slate snaps shut.
    RaiseLow,
}

/// The film slate Claude holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Slate {
    Open,
    Shut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Codex {
    Stand,
    Crouch,
    StepA,
    StepB,
    /// One hand up, in its two places of a wave.
    WaveIn,
    WaveOut,
}

/// What Codex's screen shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Screen {
    /// The prompt, with or without its cursor.
    Prompt {
        cursor: bool,
    },
    Shut,
    Happy,
    Play,
}

/// Which way a character looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Way {
    Left,
    Ahead,
    Right,
}

impl Way {
    fn sign(self) -> i32 {
        match self {
            Self::Left => -1,
            Self::Ahead => 0,
            Self::Right => 1,
        }
    }
}

/// Whom the shapeshifter stands as.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Shape {
    Own,
    Claude,
    Codex,
}

/// How far the shapeshifter has sunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Melt {
    None,
    Sag,
    Slump,
    Puddle,
}

impl Melt {
    fn share(self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Sag => 0.22,
            Self::Slump => 0.58,
            Self::Puddle => 1.0,
        }
    }
}

/// What the shapeshifter does in one drawing, besides melting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Bit {
    None,
    Blink,
    /// Taller than it should be, as it springs up.
    Tall,
    /// Lower than it should be, as it lands.
    Low,
    /// Its top trails behind as it moves the other way.
    LeanLeft,
    LeanRight,
}

/// One drawing of one character.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Pose {
    Claude(Claude, Option<Slate>),
    Codex(Codex, Screen, Way),
    Agy(Shape, Melt, Bit),
}

/// Cells of one color side by side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Run {
    pub x: i32,
    pub up: i32,
    pub w: i32,
    pub rgb: u32,
}

/// Cells by `(up, x)`.
type Cells = BTreeMap<(i32, i32), u32>;

/// More drawings than all acts use; past it the memory starts over.
const KEPT_MAX: usize = 96;

/// The runs of `pose`, worked out the first time and kept.
pub(crate) fn runs(pose: Pose) -> Rc<Vec<Run>> {
    thread_local! {
        static KEPT: RefCell<HashMap<Pose, Rc<Vec<Run>>>> = RefCell::new(HashMap::new());
    }
    KEPT.with(|kept| {
        let mut kept = kept.borrow_mut();
        if kept.len() >= KEPT_MAX && !kept.contains_key(&pose) {
            kept.clear();
        }
        kept.entry(pose)
            .or_insert_with(|| {
                Rc::new(merge(&match pose {
                    Pose::Claude(body, slate) => claude(body, slate),
                    Pose::Codex(stance, screen, way) => codex(stance, screen, way),
                    Pose::Agy(shape, melt, bit) => agy(shape, melt, bit),
                }))
            })
            .clone()
    })
}

fn merge(cells: &Cells) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    for (&(up, x), &rgb) in cells {
        match runs.last_mut() {
            Some(run) if run.up == up && run.x + run.w == x && run.rgb == rgb => run.w += 1,
            _ => runs.push(Run { x, up, w: 1, rgb }),
        }
    }
    runs
}

/// The color a letter of the grids stands for; `None` leaves the cell clear.
fn color(letter: char) -> Option<u32> {
    Some(match letter {
        // Claude: body, its shaded side, eyes.
        '#' => 0xd77757,
        '+' => 0xb2604a,
        'e' => 0x0c0a0e,
        // The slate: board, writing, stripes.
        'W' => 0xecf2f8,
        'w' => 0xbecad6,
        'b' => 0x4e5e70,
        // Codex: outline, dark, middle, light, screen, letters on it.
        'k' => 0x11183c,
        'd' => 0x4861c8,
        'm' => 0x6282e5,
        'l' => 0x7c9df3,
        's' => 0x21295e,
        'c' => 0x8ce8fa,
        _ => return None,
    })
}

/// Draws `grid` with its left cell at `x` and its lowest row `up` cells above the ground.
fn lay(cells: &mut Cells, grid: &str, x: i32, up: i32) {
    let rows = grid.lines().count() as i32;
    for (j, row) in (0..).zip(grid.lines()) {
        for (i, letter) in (0..).zip(row.chars()) {
            if let Some(rgb) = color(letter) {
                cells.insert((up + rows - 1 - j, x + i), rgb);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Claude
// ---------------------------------------------------------------------------

fn claude(body: Claude, slate: Option<Slate>) -> Cells {
    let grid = match body {
        Claude::Stand => STAND,
        Claude::Shut => SHUT,
        Claude::Crouch => CROUCH,
        Claude::Turn => TURN,
        Claude::StepA => STEP_A,
        Claude::StepB => STEP_B,
        Claude::Duck => DUCK,
        Claude::Raise => RAISE,
        Claude::RaiseLow => RAISE_LOW,
    };
    let mut cells = Cells::new();
    lay(&mut cells, grid, -12, 0);
    if let Some(slate) = slate {
        let (x, up) = match body {
            Claude::Turn => (4, 2),
            Claude::Duck => (4, 1),
            // Over the raised hand.
            _ => (-2, grid.lines().count() as i32),
        };
        let slate = match slate {
            Slate::Open => SLATE_OPEN,
            Slate::Shut => SLATE_SHUT,
        };
        lay(&mut cells, slate, x, up);
    }
    cells
}

// ---------------------------------------------------------------------------
// Codex, by parts
// ---------------------------------------------------------------------------

/// Codex's left edge, from its middle.
const CODEX_X: i32 = -13;
/// Where the row of the screen's letters is, from the ground.
const SCREEN_UP: i32 = 21;

/// The lit cells of the screen: `(from the head's left, below the first row)`.
fn screen_cells(screen: Screen) -> Vec<(i32, i32)> {
    let mut cells: Vec<(i32, i32)> = Vec::new();
    match screen {
        Screen::Prompt { .. } => {
            for (row, x) in (0..).zip([8, 9, 10, 9, 8]) {
                cells.extend([(x, row), (x + 1, row)]);
            }
        }
        Screen::Shut => cells.extend([(8, 2), (9, 2), (10, 2)]),
        Screen::Happy => {
            for x in [8, 15] {
                cells.extend([(x, 2), (x + 1, 1), (x + 2, 1), (x + 3, 2)]);
            }
        }
        Screen::Play => {
            for (x, rows) in (11..).zip([-1..6, 0..5, 0..5, 1..4, 1..4, 2..3]) {
                cells.extend(rows.map(|row| (x, row)));
            }
        }
    }
    if matches!(screen, Screen::Shut | Screen::Prompt { cursor: true }) {
        cells.extend((16..20).map(|x| (x, 4)));
    }
    cells
}

fn codex(stance: Codex, screen: Screen, way: Way) -> Cells {
    let mut cells = Cells::new();
    // Crouching: everything above the feet is two cells lower.
    let low = if stance == Codex::Crouch { 2 } else { 0 };
    let up_if = |is: bool| if is { 2 } else { 0 };
    let leg: String = LEG
        .lines()
        .skip(low as usize)
        .collect::<Vec<_>>()
        .join("\n");
    lay(&mut cells, &leg, CODEX_X + 7, up_if(stance == Codex::StepA));
    lay(
        &mut cells,
        &leg,
        CODEX_X + 13,
        up_if(stance == Codex::StepB),
    );
    let left_arm = 5 - low + up_if(stance == Codex::StepB);
    lay(&mut cells, ARM, CODEX_X + 2, left_arm);
    let mut head = way.sign();
    let hand = match stance {
        Codex::WaveIn => Some((23, 9)),
        Codex::WaveOut => Some((24, 11)),
        _ => None,
    };
    if let Some((x, up)) = hand {
        lay(&mut cells, ARM, CODEX_X + x, up);
        lay(&mut cells, ARM_UP, CODEX_X + 19, 8);
        head = -1;
    } else {
        let right_arm = 5 - low + up_if(stance == Codex::StepA);
        lay(&mut cells, ARM, CODEX_X + 19, right_arm);
    }
    lay(&mut cells, BODY, CODEX_X + 3, 5 - low);
    lay(&mut cells, HEAD, CODEX_X + head, 11 - low);
    let lit = color('c').unwrap_or_default();
    for (x, below) in screen_cells(screen) {
        let x = CODEX_X + head + way.sign() * 2 + x;
        cells.insert((SCREEN_UP - low - below, x), lit);
    }
    cells
}

// ---------------------------------------------------------------------------
// The shapeshifter
// ---------------------------------------------------------------------------

/// Cells of the widest drawing, and of the tallest.
const AGY_W: i32 = 52;
const AGY_H: i32 = 38;

/// The colors of Antigravity's logo by place: `(across, down, red, green, blue)`.
const LOGO: [(f32, f32, [f32; 3]); 9] = [
    (0.36, 0.12, [158.0, 196.0, 80.0]),
    (0.52, 0.02, [212.0, 176.0, 84.0]),
    (0.68, 0.16, [238.0, 92.0, 80.0]),
    (0.30, 0.40, [84.0, 178.0, 140.0]),
    (0.74, 0.46, [170.0, 120.0, 180.0]),
    (0.50, 0.62, [60.0, 138.0, 255.0]),
    (0.10, 0.95, [120.0, 186.0, 240.0]),
    (0.90, 0.95, [128.0, 170.0, 255.0]),
    (0.50, 1.00, [66.0, 133.0, 250.0]),
];

/// The logo's color at a place, `light` times as bright.
fn logo_color(across: f32, down: f32, light: f32) -> u32 {
    let mut sum = 0.0;
    let mut mixed = [0.0; 3];
    for (x, y, rgb) in LOGO {
        let near = 1.0 / ((across - x).powi(2) + (down - y).powi(2) + 0.004).powf(1.6);
        sum += near;
        for (part, value) in mixed.iter_mut().zip(rgb) {
            *part += near * value;
        }
    }
    mixed.into_iter().fold(0, |rgb, part| {
        (rgb << 8) | ((part / sum).floor() * light).min(255.0) as u32
    })
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * t * (t * (6.0 * t - 15.0) + 10.0)
}

/// How bright a cell of the standing `shape` is, `dx` from its middle and `v` of the way up;
/// `None` outside it.
fn tone_at(shape: Shape, dx: f32, v: f32) -> Option<f32> {
    if !(0.0..1.0).contains(&v) {
        return None;
    }
    let (grid, wide, scale) = match shape {
        Shape::Own => {
            let half = if v > 0.45 {
                9.6 * (1.0 - ((v - 0.45) / 0.55).powf(2.6)).max(0.0).sqrt()
            } else {
                9.6 + 5.6 * ((0.45 - v) / 0.45).powf(1.7)
            };
            let gap = v < 0.30 && dx.abs() < 5.2 * (1.0 - (v / 0.30).powi(2)).sqrt();
            return (!gap && dx.abs() <= half).then_some(1.0);
        }
        Shape::Claude => (stand_rows(shape), 24.0, 5.0 / 3.0),
        Shape::Codex => (stand_rows(shape), 26.0, 1.0),
    };
    let up = (v * tall(shape) / scale + 1e-4).floor() as i32;
    let x = (dx / scale + wide / 2.0).floor() as i32;
    grid.get(&(up, x)).copied()
}

/// The height of a standing shape in cells.
fn tall(shape: Shape) -> f32 {
    match shape {
        Shape::Own => 25.0,
        Shape::Claude => 18.4,
        Shape::Codex => 32.0,
    }
}

/// How bright each cell of a drawing is, by its place.
type Brightness = Rc<HashMap<(i32, i32), f32>>;

/// How bright each cell of a friend is, its left edge at 0: the copy keeps the friend's shading.
fn stand_rows(shape: Shape) -> Brightness {
    thread_local! {
        static ROWS: RefCell<HashMap<Shape, Brightness>> = RefCell::new(HashMap::new());
    }
    ROWS.with(|rows| {
        rows.borrow_mut()
            .entry(shape)
            .or_insert_with(|| {
                let mut cells = Cells::new();
                if shape == Shape::Claude {
                    lay(&mut cells, STAND, 0, 0);
                } else {
                    for (part, x, up) in [
                        (LEG, 7, 0),
                        (LEG, 13, 0),
                        (ARM, 2, 5),
                        (ARM, 19, 5),
                        (BODY, 3, 5),
                        (HEAD, 0, 11),
                    ] {
                        lay(&mut cells, part, x, up);
                    }
                }
                let light = |rgb: u32| match rgb {
                    0xd77757 | 0x6282e5 => 1.0,
                    0x7c9df3 => 1.12,
                    0x4861c8 => 0.80,
                    0x11183c => 0.42,
                    _ => 0.34,
                };
                Rc::new(cells.into_iter().map(|(at, c)| (at, light(c))).collect())
            })
            .clone()
    })
}

/// How far the shape reaches from its middle at `v`.
fn half_width(shape: Shape, v: f32) -> f32 {
    (0..26)
        .rev()
        .find(|d| tone_at(shape, *d as f32 + 0.5, v).is_some())
        .map_or(0.0, |d| d as f32 + 1.0)
}

/// How far it reaches at `v` or anywhere above: what a melting shape spreads to.
fn reach(shape: Shape, v: f32) -> f32 {
    ((v * 24.0) as i32..24)
        .map(|j| half_width(shape, (j as f32 + 0.5) / 24.0).min(24.0))
        .fold(0.0, f32::max)
}

/// One row of the melting shape, `up` cells above the ground: each row flows from its own width
/// to the puddle's, and gaps close from their sides.
fn melting_row(cells: &mut Cells, shape: Shape, m: f32, up: i32) {
    let top = tall(shape) * (1.0 - m) + 5.2 * m;
    let v = (up as f32 + 0.5) / top;
    if v >= 1.0 {
        return;
    }
    let spread = (m * 1.8).min(1.0);
    let own = half_width(shape, v);
    let puddle = 17.5 * (1.0 - v.powf(2.2)).sqrt();
    let flowing = own * (1.0 - spread) + own.max(reach(shape, v)) * spread;
    let half = flowing * (1.0 - ease(m)) + puddle * ease(m);
    let squeeze = if half > 0.0 { own / half } else { 1.0 };
    let middle = |i: i32| i as f32 + 0.5 - AGY_W as f32 / 2.0;
    let row: Vec<Option<f32>> = (0..AGY_W)
        .map(|i| tone_at(shape, middle(i) * squeeze, v))
        .collect();
    for i in (0..AGY_W).filter(|i| middle(*i).abs() <= half) {
        let near = || {
            (0..AGY_W)
                .filter(|q| row[*q as usize].is_some())
                .map(|q| (i - q).abs())
                .min()
        };
        let tone = match row[i as usize] {
            Some(tone) => tone,
            None if m > 0.0 && near().is_some_and(|gap| gap as f32 <= m * 13.0) => 1.0,
            None => continue,
        };
        let light = tone + (1.0 - tone) * ease(m * 1.8);
        let down = (1.0 - (up as f32 + 0.5) / 27.0).max(0.0);
        let rgb = logo_color(middle(i) / 34.0 + 0.5, down, light);
        cells.insert((up, i - AGY_W / 2), rgb);
    }
}

fn agy(shape: Shape, melt: Melt, bit: Bit) -> Cells {
    const EYE: u32 = 0x0e142c;
    const GLINT: u32 = 0xf0f8ff;
    let m = melt.share();
    let mut cells = Cells::new();
    for up in 0..AGY_H {
        melting_row(&mut cells, shape, m, up);
    }
    // The eyes: how far up the shape, and how far from its middle.
    let (high, apart) = match shape {
        Shape::Own => (0.60, 4.0),
        Shape::Claude => (0.80, 7.6),
        Shape::Codex => (0.60, 5.0),
    };
    let up = if melt == Melt::Puddle {
        3
    } else {
        (high * (tall(shape) * (1.0 - m) + 5.2 * m)) as i32
    };
    let apart = (apart * (1.0 - m) + 5.0 * m).round() as i32;
    for x in [-apart - 1, apart - 1] {
        let mut pair = |up: i32| {
            cells.insert((up, x), EYE);
            cells.insert((up, x + 1), EYE);
        };
        if bit == Bit::Blink || melt == Melt::Puddle {
            pair(up);
        } else {
            let rows = if melt == Melt::Slump { 3 } else { 4 };
            (0..rows).for_each(|j| pair(up + 1 - j));
            cells.insert((up + 1, x), GLINT);
        }
    }
    match bit {
        Bit::None | Bit::Blink => cells,
        // Two more rows like the one at its hip, or one less.
        Bit::Tall => cells
            .into_iter()
            .flat_map(|((up, x), rgb)| match up {
                ..7 => vec![((up, x), rgb)],
                7 => vec![((7, x), rgb), ((8, x), rgb), ((9, x), rgb)],
                _ => vec![((up + 2, x), rgb)],
            })
            .collect(),
        Bit::Low => cells
            .into_iter()
            .filter(|((up, _), _)| *up != 8)
            .map(|((up, x), rgb)| ((up - i32::from(up > 8), x), rgb))
            .collect(),
        Bit::LeanLeft | Bit::LeanRight => {
            let way = if bit == Bit::LeanLeft { -1 } else { 1 };
            cells
                .into_iter()
                .map(|((up, x), rgb)| ((up, x + way * (up / 7)), rgb))
                .collect()
        }
    }
}

// ---------------------------------------------------------------------------
// The grids; `color` says what each letter is
// ---------------------------------------------------------------------------

const STAND: &str = "\
......############......
......#ee######ee#......
......#ee######ee#......
...##################...
...##################...
...##################...
......############......
......############......
......#.#......#.#......
......#.#......#.#......
......#.#......#.#......";
const SHUT: &str = "\
......############......
......############......
......#ee######ee#......
...##################...
...##################...
...##################...
......############......
......############......
......#.#......#.#......
......#.#......#.#......
......#.#......#.#......";
const CROUCH: &str = "\
......############......
......#ee######ee#......
......#ee######ee#......
......############......
....################....
....################....
....################....
......############......
......#.#......#.#......
......#.#......#.#......";
const TURN: &str = "\
......+###########......
......+##ee####ee#......
......+##ee####ee#......
......+###########......
......+######+++##......
......+######++###......
......+###########......
......+###########......
......+.#.....#.#.......
......+.#.....#.#.......
......+.#.....#.#.......";
const STEP_A: &str = "\
......+###########......
......+##ee####ee#......
......+##ee####ee#......
......+###########......
......+######+++##......
......+######++###......
......+###########......
......+###########......
.......+.#.....#.#......
.......+.#.....#.#......
.......+.......#........";
const STEP_B: &str = "\
......+###########......
......+##ee####ee#......
......+##ee####ee#......
......+###########......
......+######+++##......
......+######++###......
......+###########......
......+###########......
.....+.#.....#.#........
.....+.#.....#.#........
.......#.......#........";
const DUCK: &str = "\
......+###########......
......+##ee####ee#......
......+##ee####ee#......
......+###########......
......+######+++##......
......+######++###......
......+###########......
......+###########......
......+.#.....#.#.......
......+.#.....#.#.......";
const RAISE: &str = "\
..............+##.......
..............+##.......
...........#######......
......########ee##......
......#ee#####ee##......
......#ee#########......
...###############......
...###############......
...###############......
......############......
......############......
......#.#......#.#......
......#.#......#.#......
......#.#......#.#......";
const RAISE_LOW: &str = "\
..............+##.......
...........#######......
......########ee##......
......#ee#####ee##......
......#ee#########......
...###############......
...###############......
...###############......
......############......
......############......
......#.#......#.#......
......#.#......#.#......
......#.#......#.#......";
const SLATE_OPEN: &str = "\
........bWW
....bWWbbW.
WWbbWWb....
WWWWWWWWWWW
WwwwwWwwwwW
WWWWWWWWWWW
WwwwwwwwWWW";
const SLATE_SHUT: &str = "\
WWbbWWbbWWb
WbbWWbbWWbb
WWWWWWWWWWW
WwwwwWwwwwW
WWWWWWWWWWW
WwwwwwwwWWW";
const HEAD: &str = "\
.........kkkkk.kkkk.......
.......kkllllkkllllkk.....
......kllllllllllllllk....
.....kllllllllllllllllk...
.....kllllllllllllllllk...
...kkmlllllllllllllllllkk.
..kmmlllllllllllllllllllmk
.kmmlllllllllllllllllllllk
.kmmllllssssssssssssslllmk
kdmmlllsssssssssssssssllmk
kdmmllsssssssssssssssssmmk
kdmmmlsssssssssssssssssmmk
kddmmlsssssssssssssssssmmk
kddmmmsssssssssssssssssmmk
.kdmmmsssssssssssssssssmdk
.kdmmmsssssssssssssssssmk.
.kddmmmsssssssssssssssmmk.
..kddmmmsssssssssssssmmdk.
..kkdddmmmmmmmmmmmmmmddk..
....kkddddmmmmmmmmdddkk...
......kkkkkkkkkkkkkkk.....";
const BODY: &str = "\
...kddmmmmmmmmmddk...
...kdmmcmmmmmmmmdk...
...kdmmmcmmccmmmdk...
...kdmmcmmmmmmmmdk...
...kddmmmmmmmmmddk...
....kddddddddddddk...";
const ARM: &str = "\
.kkk.
kdmmk
kdmmk
kddmk
kdddk
.kkk.";
const LEG: &str = "\
kdmmdk
kdmmdk
kdmmdk
kdmmdk
kddddk
kkkkkk";
const ARM_UP: &str = "\
kkkkkkk
dmmmmdk
dmmmdk.
kkkkk..";
