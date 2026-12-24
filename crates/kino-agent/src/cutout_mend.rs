//! Repairs a cut-out's matte once its edge was keyed against the empty background (the plate). The
//! key opens every part of the figure that is colored like the wall behind it (a gray belt on a
//! gray wall), and leaves scraps of a thing that fell. Here a part that Vision had solid and that
//! is not really the wall comes back, a small hole that is not an opening is filled, and a loose
//! piece that flashes by or is the background's own is dropped. What is not sure stays as it is and
//! goes in the report. The agent's own `keep` and `drop` marks come first.

use std::collections::VecDeque;

use crate::cutout_matte::{EdgeRefiner, HOLE_SHARE};

const HALF: u8 = 128;
/// A pixel this close to the empty background (or to the background just beside it) is background.
const LIKE: i32 = 3;
/// A part keyed out of the figure comes back when fewer of its pixels than this are background...
const LIKE_LITTLE: f64 = 0.25;
/// ...and a hole or a piece is background when at least this many are.
const LIKE_MOST: f64 = 0.5;
/// Loose pieces and holes smaller than this share of the picture (60 px at 1080p) are noise.
const SPECK: f64 = 0.00003;
/// Where Vision saw no opening, one below this share (16 x 16 px at 1080p) is a slip of the key.
pub const SLIP: f64 = 4.0 * SPECK;
/// A piece at least this share of the figure's size is another subject, not a scrap.
const BIG: f64 = 0.25;
/// A piece that covers less than this share of its length squared is thin (a stick).
const THIN: f64 = 0.12;
/// A piece this near the figure (a share of the picture's width) can be a hand whose cuff is gone.
const NEAR: f64 = 0.03;
/// A part has the color of the background beside it when at least this share of its pixels do.
const WALL: f64 = 0.7;
/// A thin part that sticks out of the figure is looked at from this length (of the width) on.
const SPUR: f64 = 0.05;
/// A piece seen for longer than this many seconds is a thing in the shot, not a slip.
const LASTS: f64 = 2.0;
/// Holes and pieces are compared between frames on every GRID-th pixel.
const GRID: usize = 4;

/// Where the agent pointed, in % of the clip's picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Area {
    Point([f64; 2]),
    Box([f64; 4]),
}

/// One `keep` or `drop` of the agent: where, and in which frames [first, end) of the run.
#[derive(Clone, Debug)]
pub struct Mark {
    pub keep: bool,
    pub area: Area,
    pub frames: (usize, usize),
    /// Whether it changed anything in any frame.
    pub used: bool,
}

/// A hole or a piece over the frames it was seen in: the middle in % of the picture where it was
/// largest.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub first: usize,
    pub last: usize,
    pub at: [f64; 2],
    size: usize,
}

/// What was repaired, and what was left and may still look wrong.
#[derive(Default, Debug)]
pub struct Repairs {
    /// Holes filled or parts brought back, over all frames, and in how many frames.
    pub filled: usize,
    pub filled_frames: usize,
    pub dropped: Vec<Seen>,
    pub kept: Vec<Seen>,
    /// Holes left open that may not be openings.
    pub open: Vec<Seen>,
}

struct Hole {
    pixels: Vec<u32>,
    at: [f64; 2],
}

struct Piece {
    pixels: Vec<u32>,
    track: usize,
    /// The agent's word: keep or drop.
    told: Option<bool>,
}

/// One loose piece followed through the frames.
struct Track {
    seen: Seen,
    /// It was there when the shot began.
    opens: bool,
    /// Its box and cells in the last frame it was seen in.
    center: [f64; 2],
    long: f64,
    cells: Vec<u32>,
    frames: usize,
    /// Came off the figure, or went back into it.
    joined: bool,
    ended: bool,
    /// Its pixels over all frames, and how many of them in frames where it was the background
    /// itself, colored like the background beside it, and that and thin.
    all: usize,
    like: usize,
    beside: usize,
    thin: usize,
    big: bool,
    /// So near the figure that it can be a part of it with the joint missing.
    near: bool,
    told: bool,
    drop: Option<bool>,
}

struct Waiting {
    matte: Vec<u8>,
    picture: Vec<u8>,
    holes: Vec<Hole>,
    pieces: Vec<Piece>,
    shape: Shape,
}

/// Which cells the subject covers (1 the figure, 2 a loose piece) and the figure's middle.
#[derive(Clone)]
struct Shape {
    cells: Vec<u8>,
    middle: [f64; 2],
}

pub struct Mender {
    width: usize,
    height: usize,
    /// How many frames are looked at before and after each one: half a second, at most 12.
    look: usize,
    lasts: usize,
    fill: bool,
    pub marks: Vec<Mark>,
    queue: VecDeque<Waiting>,
    past: VecDeque<Shape>,
    tracks: Vec<Track>,
    pushed: usize,
    /// The first frame of this shot.
    start: usize,
    out: usize,
    repairs: Repairs,
    done: Vec<bool>,
}

/// The matte before and after its edge was keyed, and what the key compares with.
pub struct Keyed<'a> {
    pub before: Vec<u8>,
    pub after: Vec<u8>,
    pub plate: Option<(&'a EdgeRefiner, &'a [u8])>,
}

impl Mender {
    pub fn new(width: usize, height: usize, fps: f64, fill: bool, marks: Vec<Mark>) -> Self {
        Self {
            width,
            height,
            look: ((fps / 2.0).round() as usize).clamp(1, 12),
            lasts: (LASTS * fps).round() as usize,
            fill,
            marks,
            queue: VecDeque::new(),
            past: VecDeque::new(),
            tracks: Vec::new(),
            pushed: 0,
            start: 0,
            out: 0,
            repairs: Repairs::default(),
            done: vec![false; width * height],
        }
    }

    fn percent(&self, x: f64, y: f64) -> [f64; 2] {
        [
            100.0 * x / self.width as f64,
            100.0 * y / self.height as f64,
        ]
    }

    fn middle(&self, pixels: &[u32]) -> [f64; 2] {
        let (mut sx, mut sy) = (0.0, 0.0);
        for &i in pixels {
            sx += (i as usize % self.width) as f64 + 0.5;
            sy += (i as usize / self.width) as f64 + 0.5;
        }
        let n = pixels.len().max(1) as f64;
        self.percent(sx / n, sy / n)
    }

    fn inside(&self, i: u32, area: Area) -> bool {
        let at = self.percent(
            (i as usize % self.width) as f64 + 0.5,
            (i as usize / self.width) as f64 + 0.5,
        );
        match area {
            Area::Box([x, y, w, h]) => (x..=x + w).contains(&at[0]) && (y..=y + h).contains(&at[1]),
            // A point reaches 1% of the picture around it.
            Area::Point([x, y]) => (at[0] - x).abs() <= 1.0 && (at[1] - y).abs() <= 1.0,
        }
    }

    /// The last mark on a part in this frame: a point on it, or a box around at least half of it.
    /// A keep wins over a drop.
    fn told(&mut self, pixels: &[u32], frame: usize) -> Option<bool> {
        let mut said = None;
        for m in 0..self.marks.len() {
            let mark = &self.marks[m];
            if frame < mark.frames.0 || frame >= mark.frames.1 {
                continue;
            }
            let (area, keep) = (mark.area, mark.keep);
            let hits = pixels.iter().filter(|i| self.inside(**i, area)).count();
            let on = match area {
                Area::Point(_) => hits > 0,
                Area::Box(_) => 2 * hits >= pixels.len(),
            };
            if on {
                self.marks[m].used = true;
                said = Some(said == Some(true) || keep);
            }
        }
        said
    }

    /// The joined parts of the pixels `on` picks inside the box, each with whether it reaches the
    /// box's border.
    fn parts(
        &mut self,
        (x0, y0, x1, y1): (usize, usize, usize, usize),
        eight: bool,
        on: impl Fn(usize) -> bool,
    ) -> Vec<(Vec<u32>, bool)> {
        let width = self.width;
        for y in y0..=y1 {
            self.done[y * width + x0..=y * width + x1].fill(false);
        }
        let mut found = Vec::new();
        for y in y0..=y1 {
            for x in x0..=x1 {
                let start = y * width + x;
                if self.done[start] || !on(start) {
                    continue;
                }
                self.done[start] = true;
                let (mut part, mut head, mut border) = (vec![start as u32], 0, false);
                while head < part.len() {
                    let i = part[head] as usize;
                    head += 1;
                    let (px, py) = (i % width, i / width);
                    border |= px == x0 || px == x1 || py == y0 || py == y1;
                    for ny in py.saturating_sub(1).max(y0)..=(py + 1).min(y1) {
                        for nx in px.saturating_sub(1).max(x0)..=(px + 1).min(x1) {
                            let j = ny * width + nx;
                            if (eight || nx == px || ny == py) && !self.done[j] && on(j) {
                                self.done[j] = true;
                                part.push(j as u32);
                            }
                        }
                    }
                }
                found.push((part, border));
            }
        }
        found
    }

    /// The share of a part's pixels that are the empty background, where it is known.
    fn like(pixels: &[u32], plate: Option<(&EdgeRefiner, &[u8])>) -> Option<f64> {
        let (refiner, yuv) = plate?;
        let (mut known, mut like) = (0usize, 0usize);
        for &i in pixels {
            if let Some(gap) = refiner.gap(yuv, i as usize) {
                known += 1;
                like += usize::from(gap <= LIKE);
            }
        }
        (2 * known >= pixels.len().max(1)).then_some(like as f64 / known as f64)
    }

    /// Whether a part has the color of the background beside it.
    fn wall_colored(pixels: &[u32], plate: Option<(&EdgeRefiner, &[u8])>) -> bool {
        plate.is_some_and(|(refiner, yuv)| refiner.beside(yuv, pixels) >= WALL)
    }

    /// Clears long thin parts that stick out of the figure and have the color of the background
    /// beside them: a plank the figure stands in front of.
    fn spurs(
        &mut self,
        matte: &mut [u8],
        area: (usize, usize, usize, usize),
        frame: usize,
        speck: usize,
        plate: Option<(&EdgeRefiner, &[u8])>,
    ) {
        if plate.is_none() {
            return;
        }
        let (x0, y0, x1, y1) = area;
        let (w, h, width) = (x1 - x0 + 1, y1 - y0 + 1, self.width);
        let r = 2.max(width / 160);
        let solid: Vec<bool> = (0..w * h)
            .map(|k| matte[(y0 + k / w) * width + x0 + k % w] >= HALF)
            .collect();
        let wide = spread(&spread(&solid, w, h, r, true), w, h, r, false);
        let found = self.parts(area, true, |i| {
            let k = (i / width - y0) * w + i % width - x0;
            solid[k] && !wide[k]
        });
        for (pixels, _) in found {
            if pixels.len() < 4 * speck {
                continue;
            }
            let (_, long) = self.extent(&pixels);
            if long < SPUR * width as f64
                || pixels.len() as f64 >= THIN * long * long
                || !Self::wall_colored(&pixels, plate)
                || self.told(&pixels, frame) == Some(true)
            {
                continue;
            }
            let at = self.middle(&pixels);
            note(&mut self.repairs.dropped, frame, at, pixels.len());
            self.clear(matte, &pixels);
        }
    }

    /// The middle and the diagonal of a part's box, in pixels.
    fn extent(&self, pixels: &[u32]) -> ([f64; 2], f64) {
        let (mut x0, mut y0, mut x1, mut y1) = (self.width, self.height, 0, 0);
        for &i in pixels {
            let (x, y) = (i as usize % self.width, i as usize / self.width);
            (x0, x1, y0, y1) = (x0.min(x), x1.max(x), y0.min(y), y1.max(y));
        }
        let (w, h) = ((x1 - x0 + 1) as f64, (y1 - y0 + 1) as f64);
        ([(x0 + x1) as f64 / 2.0, (y0 + y1) as f64 / 2.0], w.hypot(h))
    }

    /// Brings back the parts the key cut out of the figure that are wider than an edge and are not
    /// the wall: a gray cuff on a gray wall keeps the hand on the arm.
    fn rejoin(
        &mut self,
        keyed: &mut Keyed,
        area: (usize, usize, usize, usize),
        frame: usize,
    ) -> usize {
        let Some((refiner, _)) = keyed.plate else {
            return 0;
        };
        let r = 2.max(refiner.band / 12);
        let (x0, y0, x1, y1) = area;
        let (w, h) = (x1 - x0 + 1, y1 - y0 + 1);
        let width = self.width;
        let at = |x: usize, y: usize| (y0 + y) * width + x0 + x;
        let opened: Vec<bool> = (0..w * h)
            .map(|k| {
                let i = at(k % w, k / w);
                keyed.before[i] >= HALF && keyed.after[i] < HALF
            })
            .collect();
        let core = spread(&opened, w, h, r, true);
        let found = self.parts(area, true, |i| core[(i / width - y0) * w + i % width - x0]);
        let mut back = vec![false; w * h];
        let mut count = 0;
        for (part, _) in found {
            let told = self.told(&part, frame);
            let wall = Self::like(&part, keyed.plate).is_none_or(|like| like >= LIKE_LITTLE);
            if told == Some(false) || (told.is_none() && wall) {
                continue;
            }
            count += 1;
            for i in part {
                let i = i as usize;
                back[(i / width - y0) * w + i % width - x0] = true;
            }
        }
        if count > 0 {
            for (k, back) in spread(&back, w, h, r + 2, false).into_iter().enumerate() {
                let i = at(k % w, k / w);
                if back && keyed.before[i] > keyed.after[i] {
                    keyed.after[i] = keyed.before[i];
                }
            }
        }
        count
    }

    /// Without a known background: whether a hole looks like the figure around it more than like
    /// what is outside the figure beside it.
    fn figure_colored(&self, pixels: &[u32], matte: &[u8], picture: &[u8]) -> bool {
        let (width, height) = (self.width, self.height);
        let (mut x0, mut y0, mut x1, mut y1) = (width, height, 0, 0);
        let mut hole = [0f64; 3];
        for &i in pixels {
            let (x, y) = (i as usize % width, i as usize / width);
            (x0, x1, y0, y1) = (x0.min(x), x1.max(x), y0.min(y), y1.max(y));
            for (c, sum) in hole.iter_mut().enumerate() {
                *sum += f64::from(picture[4 * i as usize + c]);
            }
        }
        let own: std::collections::HashSet<u32> = pixels.iter().copied().collect();
        let mean = |room: usize, on: &dyn Fn(usize) -> bool| -> Option<f64> {
            let (mut sum, mut n) = ([0f64; 3], 0f64);
            for y in y0.saturating_sub(room)..=(y1 + room).min(height - 1) {
                for x in x0.saturating_sub(room)..=(x1 + room).min(width - 1) {
                    let i = y * width + x;
                    if on(i) {
                        n += 1.0;
                        for (c, s) in sum.iter_mut().enumerate() {
                            *s += f64::from(picture[4 * i + c]);
                        }
                    }
                }
            }
            (n >= 20.0).then(|| {
                (0..3)
                    .map(|c| (sum[c] / n - hole[c] / pixels.len() as f64).powi(2))
                    .sum::<f64>()
                    .sqrt()
            })
        };
        let figure = mean(6, &|i| matte[i] >= 250);
        let room = 24.max(2 * (x1 - x0).max(y1 - y0));
        let outside = mean(room, &|i| matte[i] == 0 && !own.contains(&(i as u32)));
        match (figure, outside) {
            (Some(figure), Some(outside)) => figure * 1.5 < outside,
            _ => true,
        }
    }

    /// The figure's matte made solid over a hole, its soft rim too.
    fn close(&self, matte: &mut [u8], pixels: &[u32]) {
        for &i in pixels {
            let (x, y) = (i as usize % self.width, i as usize / self.width);
            for ny in y.saturating_sub(3)..=(y + 3).min(self.height - 1) {
                for v in &mut matte[ny * self.width + x.saturating_sub(3)
                    ..=ny * self.width + (x + 3).min(self.width - 1)]
                {
                    if *v >= HALF {
                        *v = 255;
                    }
                }
            }
        }
        for &i in pixels {
            matte[i as usize] = 255;
        }
    }

    /// Clears a piece and up to 6 px of the soft rim around it.
    fn clear(&self, matte: &mut [u8], pixels: &[u32]) {
        let mut edge: Vec<u32> = pixels.to_vec();
        for &i in pixels {
            matte[i as usize] = 0;
        }
        for _ in 0..6 {
            let mut next = Vec::new();
            for &i in &edge {
                let (x, y) = (i as usize % self.width, i as usize / self.width);
                for ny in y.saturating_sub(1)..=(y + 1).min(self.height - 1) {
                    for nx in x.saturating_sub(1)..=(x + 1).min(self.width - 1) {
                        let j = ny * self.width + nx;
                        if matte[j] > 0 && matte[j] < HALF {
                            matte[j] = 0;
                            next.push(j as u32);
                        }
                    }
                }
            }
            edge = next;
        }
    }

    /// One keyed frame in; the frames that are ready out, as (matte, picture).
    pub fn push(&mut self, mut keyed: Keyed, picture: Vec<u8>) -> Vec<(Vec<u8>, Vec<u8>)> {
        let frame = self.pushed;
        self.pushed += 1;
        let (width, height) = (self.width, self.height);
        let speck = (SPECK * (width * height) as f64).ceil() as usize;
        let mut waiting = Waiting {
            matte: Vec::new(),
            picture,
            holes: Vec::new(),
            pieces: Vec::new(),
            shape: Shape {
                cells: vec![0; width.div_ceil(GRID) * height.div_ceil(GRID)],
                middle: [50.0, 50.0],
            },
        };
        let mut filled = 0;
        if let Some(area) = bounds(&keyed.before, &keyed.after, width, height) {
            filled += self.rejoin(&mut keyed, area, frame);
            self.keep_boxes(&mut keyed, frame);
            let limit = HOLE_SHARE * (width * height) as f64;
            let mut closed: Vec<Vec<u32>> = Vec::new();
            let after = &keyed.after;
            for (pixels, border) in self.parts(area, false, |i| after[i] < HALF) {
                if border {
                    continue;
                }
                let told = self.told(&pixels, frame);
                let solid = pixels
                    .iter()
                    .filter(|i| keyed.before[**i as usize] >= HALF)
                    .count();
                let keyed_out = 2 * solid >= pixels.len();
                let like = Self::like(&pixels, keyed.plate);
                let slip = SLIP * (width * height) as f64;
                let tiny = pixels.len() <= speck || (keyed_out && pixels.len() as f64 <= slip);
                if told == Some(true) {
                    closed.push(pixels);
                    continue;
                }
                if told == Some(false)
                    || !self.fill
                    || (!keyed_out && pixels.len() as f64 > limit)
                    || (!tiny && like.is_some_and(|like| like >= LIKE_MOST))
                {
                    continue;
                }
                // Not the wall, or colored like the figure: closed. Else the frames around say.
                if tiny
                    || like.is_some()
                    || self.figure_colored(&pixels, &keyed.after, &waiting.picture)
                {
                    closed.push(pixels);
                } else {
                    let at = self.middle(&pixels);
                    waiting.holes.push(Hole { pixels, at });
                }
            }
            let mut matte = std::mem::take(&mut keyed.after);
            for hole in &closed {
                filled += usize::from(hole.len() > speck);
                self.close(&mut matte, hole);
            }
            self.spurs(&mut matte, area, frame, speck, keyed.plate);
            self.pieces(&mut matte, area, frame, speck, keyed.plate, &mut waiting);
            keyed.after = matte;
        }
        self.repairs.filled += filled;
        self.repairs.filled_frames += usize::from(filled > 0);
        waiting.matte = keyed.after;
        self.queue.push_back(waiting);
        if self.queue.len() > self.look {
            vec![self.release()]
        } else {
            Vec::new()
        }
    }

    /// Inside a keep box what Vision or the key left out comes back: Vision's own matte, and what
    /// is clearly not the empty background.
    fn keep_boxes(&mut self, keyed: &mut Keyed, frame: usize) {
        for m in 0..self.marks.len() {
            let mark = &self.marks[m];
            let Area::Box(area) = mark.area else { continue };
            if !mark.keep || frame < mark.frames.0 || frame >= mark.frames.1 {
                continue;
            }
            let mut used = false;
            for i in box_pixels(area, self.width, self.height) {
                let seen = keyed
                    .plate
                    .and_then(|(refiner, yuv)| refiner.gap(yuv, i))
                    .is_some_and(|gap| gap >= 28);
                let value = if seen { 255 } else { keyed.before[i] };
                if value > keyed.after[i] {
                    used |= value >= HALF && keyed.after[i] < HALF;
                    keyed.after[i] = value;
                }
            }
            self.marks[m].used |= used;
        }
    }

    /// A drop box is cleared, except inside a keep box. Last of all, in the finished frame: nothing
    /// closes it again, and what looks for the figure does not see a hole in it.
    pub fn clear_boxes(&mut self, matte: &mut [u8], frame: usize) {
        let now = |mark: &Mark| frame >= mark.frames.0 && frame < mark.frames.1;
        for m in 0..self.marks.len() {
            let mark = &self.marks[m];
            let Area::Box(area) = mark.area else { continue };
            if mark.keep || !now(mark) {
                continue;
            }
            let kept: Vec<Area> = self
                .marks
                .iter()
                .filter(|k| k.keep && now(k) && matches!(k.area, Area::Box(_)))
                .map(|k| k.area)
                .collect();
            let mut used = false;
            for i in box_pixels(area, self.width, self.height) {
                if matte[i] > 0 && !kept.iter().any(|k| self.inside(i as u32, *k)) {
                    used |= matte[i] >= HALF;
                    matte[i] = 0;
                }
            }
            self.marks[m].used |= used;
        }
    }

    /// The parts beside the figure (the largest one): specks go, the rest is followed from the
    /// frame before.
    fn pieces(
        &mut self,
        matte: &mut [u8],
        area: (usize, usize, usize, usize),
        frame: usize,
        speck: usize,
        plate: Option<(&EdgeRefiner, &[u8])>,
        waiting: &mut Waiting,
    ) {
        let width = self.width;
        let columns = width.div_ceil(GRID);
        let cell = |i: u32| (i as usize / width / GRID) * columns + i as usize % width / GRID;
        let mut parts = {
            let matte = &*matte;
            self.parts(area, true, |i| matte[i] >= HALF)
        };
        let Some(main) = (0..parts.len()).max_by_key(|k| parts[*k].0.len()) else {
            return;
        };
        let figure = parts.swap_remove(main).0;
        waiting.shape.middle = self.middle(&figure);
        for &i in &figure {
            waiting.shape.cells[cell(i)] = 1;
        }
        let before = self.queue.back().map(|w| w.shape.cells.clone());
        let mut taken: Vec<usize> = Vec::new();
        for (pixels, _) in parts {
            let told = self.told(&pixels, frame);
            if told == Some(false) || (told.is_none() && pixels.len() < speck) {
                if told.is_some() {
                    let at = self.middle(&pixels);
                    note(&mut self.repairs.dropped, frame, at, pixels.len());
                }
                self.clear(matte, &pixels);
                continue;
            }
            let mut cells: Vec<u32> = pixels.iter().map(|i| cell(*i) as u32).collect();
            cells.dedup();
            cells.sort_unstable();
            cells.dedup();
            for &c in &cells {
                waiting.shape.cells[c as usize] = 2;
            }
            let (center, long) = self.extent(&pixels);
            let size = pixels.len();
            let at = self.middle(&pixels);
            let like = Self::like(&pixels, plate).is_some_and(|like| like >= LIKE_MOST);
            let thin = (size as f64) < THIN * long * long;
            let near_wall = Self::wall_colored(&pixels, plate);
            let big = size as f64 >= BIG * figure.len() as f64;
            let near = {
                let reach = 1.max((NEAR * columns as f64) as usize);
                let (all, rows) = (&waiting.shape.cells, self.height.div_ceil(GRID));
                cells.iter().step_by((cells.len() / 64).max(1)).any(|c| {
                    let (cx, cy) = (*c as usize % columns, *c as usize / columns);
                    (cy.saturating_sub(reach)..=(cy + reach).min(rows - 1)).any(|y| {
                        all[y * columns + cx.saturating_sub(reach)
                            ..=y * columns + (cx + reach).min(columns - 1)]
                            .contains(&1)
                    })
                })
            };
            // The nearest piece of the frame before of about this size is the same one.
            let same = (0..self.tracks.len())
                .filter(|k| !taken.contains(k))
                .filter(|k| {
                    let t = &self.tracks[*k];
                    t.seen.last + 1 == frame
                        && !t.ended
                        && t.long < 3.0 * long
                        && long < 3.0 * t.long
                })
                .map(|k| {
                    let c = self.tracks[k].center;
                    (k, (c[0] - center[0]).hypot(c[1] - center[1]))
                })
                .filter(|(k, d)| *d <= long.max(self.tracks[*k].long) + 0.02 * width as f64)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(k, _)| k);
            let k = same.unwrap_or_else(|| {
                let on = before
                    .as_ref()
                    .map_or(0, |b| cells.iter().filter(|c| b[**c as usize] == 1).count());
                self.tracks.push(Track {
                    seen: Seen {
                        first: frame,
                        last: frame,
                        at,
                        size: 0,
                    },
                    opens: frame == self.start,
                    center,
                    long,
                    cells: Vec::new(),
                    frames: 0,
                    joined: 2 * on >= cells.len(),
                    ended: false,
                    all: 0,
                    like: 0,
                    beside: 0,
                    thin: 0,
                    big: false,
                    near: false,
                    told: false,
                    drop: None,
                });
                self.tracks.len() - 1
            });
            taken.push(k);
            let track = &mut self.tracks[k];
            track.seen.last = frame;
            if size > track.seen.size {
                (track.seen.size, track.seen.at) = (size, at);
            }
            (track.center, track.long, track.cells) = (center, long, cells);
            track.frames += 1;
            track.all += size;
            track.like += size * usize::from(like);
            track.beside += size * usize::from(near_wall);
            track.thin += size * usize::from(thin && near_wall);
            track.big |= big;
            track.near |= near;
            track.told |= told.is_some();
            waiting.pieces.push(Piece {
                pixels,
                track: k,
                told,
            });
        }
        // A piece gone in this frame either went back into the figure or is over.
        for track in self.tracks.iter_mut().filter(|t| !t.ended) {
            if track.seen.last < frame {
                let on = track
                    .cells
                    .iter()
                    .filter(|c| waiting.shape.cells[**c as usize] == 1)
                    .count();
                track.joined |= 2 * on >= track.cells.len();
                track.ended = true;
                track.cells = Vec::new();
            }
        }
    }

    /// Whether a piece goes: it is the background itself; or it has the color of the background
    /// beside it and is thin or flashes by (a plank that fell); or it came from nowhere, far from
    /// the figure, and was gone within half a second. A piece of its own color that came off the
    /// figure, goes back into it or is near it stays, and so does a large one.
    fn drops(&self, k: usize) -> bool {
        let t = &self.tracks[k];
        if t.big {
            return false;
        }
        let flash = (t.ended || t.seen.last + 1 < self.pushed) && t.frames <= self.look;
        2 * t.like >= t.all
            || 2 * t.thin >= t.all
            || (flash && 2 * t.beside >= t.all)
            || (flash && !t.opens && !t.joined && !t.near)
    }

    /// The oldest waiting frame, its open questions answered from the frames around it.
    fn release(&mut self) -> (Vec<u8>, Vec<u8>) {
        let mut frame = self.queue.pop_front().expect("a waiting frame");
        let index = self.out;
        self.out += 1;
        let slip = SLIP * (self.width * self.height) as f64;
        let mut filled = 0;
        for hole in std::mem::take(&mut frame.holes) {
            let around: Vec<&Shape> = self
                .past
                .iter()
                .chain(self.queue.iter().map(|w| &w.shape))
                .collect();
            let closed = around
                .iter()
                .filter(|shape| self.covered(&hole.pixels, frame.shape.middle, shape))
                .count();
            if 2 * closed > around.len() {
                filled += 1;
                self.close(&mut frame.matte, &hole.pixels);
            } else if hole.pixels.len() as f64 >= slip {
                note(&mut self.repairs.open, index, hole.at, hole.pixels.len());
            }
        }
        if filled > 0 {
            self.repairs.filled += filled;
            self.repairs.filled_frames += 1;
        }
        for piece in &frame.pieces {
            if piece.told == Some(true) {
                continue;
            }
            let k = piece.track;
            let drop = match self.tracks[k].drop {
                Some(drop) => drop,
                None => self.drops(k),
            };
            self.tracks[k].drop = Some(drop);
            if drop {
                self.clear(&mut frame.matte, &piece.pixels);
            }
        }
        self.past.push_back(frame.shape);
        if self.past.len() > self.look {
            self.past.pop_front();
        }
        (frame.matte, frame.picture)
    }

    /// Whether the figure of another frame covers this place, moved with the figure's middle.
    fn covered(&self, pixels: &[u32], middle: [f64; 2], shape: &Shape) -> bool {
        let columns = self.width.div_ceil(GRID);
        let rows = shape.cells.len() / columns;
        let dx = (shape.middle[0] - middle[0]) / 100.0 * self.width as f64;
        let dy = (shape.middle[1] - middle[1]) / 100.0 * self.height as f64;
        let every = (pixels.len() / 64).max(1);
        let (mut on, mut all) = (0, 0);
        for &i in pixels.iter().step_by(every) {
            let x = ((i as usize % self.width) as f64 + dx) / GRID as f64;
            let y = ((i as usize / self.width) as f64 + dy) / GRID as f64;
            all += 1;
            if x >= 0.0 && y >= 0.0 && (x as usize) < columns && (y as usize) < rows {
                on += usize::from(shape.cells[y as usize * columns + x as usize] == 1);
            }
        }
        5 * on >= 4 * all
    }

    /// The frames still waiting.
    pub fn finish(&mut self) -> Vec<(Vec<u8>, Vec<u8>)> {
        (0..self.queue.len()).map(|_| self.release()).collect()
    }

    /// The shot is over: the frames still waiting come out, and the next frame has nothing to do
    /// with them.
    pub fn cut(&mut self) -> Vec<(Vec<u8>, Vec<u8>)> {
        let rest = self.finish();
        self.past.clear();
        self.start = self.pushed;
        for track in &mut self.tracks {
            track.ended = true;
            track.cells = Vec::new();
        }
        rest
    }

    /// What was done, once every frame is out, the largest first.
    pub fn report(&mut self) -> Repairs {
        let mut repairs = std::mem::take(&mut self.repairs);
        let seen = (SLIP * (self.width * self.height) as f64) as usize;
        for track in &self.tracks {
            if track.drop == Some(true) {
                repairs.dropped.push(track.seen.clone());
            } else if track.seen.size >= seen
                && !track.told
                && !track.big
                && track.frames < self.lasts
                && self.pushed > 1
            {
                repairs.kept.push(track.seen.clone());
            }
        }
        for list in [&mut repairs.dropped, &mut repairs.kept, &mut repairs.open] {
            list.sort_by_key(|s| std::cmp::Reverse(s.size));
        }
        repairs
    }
}

/// Adds a hole or a piece to a list: the one seen near here up to 2 frames ago goes on.
fn note(list: &mut Vec<Seen>, frame: usize, at: [f64; 2], size: usize) {
    if let Some(seen) = list
        .iter_mut()
        .rev()
        .find(|s| s.last + 3 > frame && (s.at[0] - at[0]).hypot(s.at[1] - at[1]) < 8.0)
    {
        seen.last = frame;
        if size > seen.size {
            (seen.size, seen.at) = (size, at);
        }
        return;
    }
    list.push(Seen {
        first: frame,
        last: frame,
        at,
        size,
    });
}

/// The box around both mattes with a pixel of room.
fn bounds(
    before: &[u8],
    after: &[u8],
    width: usize,
    height: usize,
) -> Option<(usize, usize, usize, usize)> {
    let a = crate::cutout_matte::nonzero_box(before, width, height);
    let b = crate::cutout_matte::nonzero_box(after, width, height);
    let (l, t, r, d) = match (a, b) {
        (Some(a), Some(b)) => (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)),
        (a, b) => a.or(b)?,
    };
    Some((
        l.saturating_sub(1),
        t.saturating_sub(1),
        (r + 1).min(width - 1),
        (d + 1).min(height - 1),
    ))
}

/// The pixels of a box in % of the picture.
fn box_pixels(area: [f64; 4], width: usize, height: usize) -> impl Iterator<Item = usize> {
    let part = |from: f64, size: f64, whole: usize| {
        let at = |v: f64| ((v / 100.0 * whole as f64).round().max(0.0) as usize).min(whole);
        at(from)..at(from + size)
    };
    let (columns, rows) = (
        part(area[0], area[2], width),
        part(area[1], area[3], height),
    );
    rows.flat_map(move |y| columns.clone().map(move |x| y * width + x))
}

/// A mask shrunk (`inner`: only where the whole square of radius r is on) or widened by r pixels.
fn spread(mask: &[bool], w: usize, h: usize, r: usize, inner: bool) -> Vec<bool> {
    let line = |get: &dyn Fn(usize) -> bool, n: usize, put: &mut dyn FnMut(usize, bool)| {
        // How many pixels of the window around k are on (off, when shrinking).
        let on = |k: usize| usize::from(get(k) != inner);
        let mut sum: usize = (0..r.min(n)).map(on).sum();
        for k in 0..n {
            if k + r < n {
                sum += on(k + r);
            }
            if k > r {
                sum -= on(k - r - 1);
            }
            put(k, (sum > 0) != inner);
        }
    };
    let mut rows = vec![false; w * h];
    for y in 0..h {
        line(&|x| mask[y * w + x], w, &mut |x, v| rows[y * w + x] = v);
    }
    let mut out = vec![false; w * h];
    for x in 0..w {
        line(&|y| rows[y * w + x], h, &mut |y, v| out[y * w + x] = v);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cutout_matte::{Plate, yuv_from_bgra};

    const W: usize = 160;
    const H: usize = 90;
    const WALL_GRAY: u8 = 130;

    /// Ten frames at 10 fps of a red figure on a gray wall. The key opened its belt (a little
    /// darker than the wall) and a window in it that shows the wall itself. A scrap of the wall's
    /// color flashes by in frames 4 and 5, and a blue thing leaves the hand in frames 6 to 8.
    /// Gives (belt, window, scrap, thing) of each frame out, and the report.
    fn run(marks: Vec<Mark>, plate: bool) -> (Vec<[bool; 4]>, Repairs, Vec<Mark>) {
        let plate = plate.then(|| {
            let mut yuv = Vec::new();
            yuv_from_bgra(&[WALL_GRAY; W * H * 4], &mut yuv);
            Plate {
                plate: yuv,
                known: vec![1; W * H],
                width: W,
                height: H,
            }
        });
        let refiner = EdgeRefiner::new(W, H, plate);
        let mut mender = Mender::new(W, H, 10.0, true, marks);
        let mut out = Vec::new();
        for frame in 0..10 {
            let mut picture = vec![WALL_GRAY; W * H * 4];
            let (mut before, mut after) = (vec![0u8; W * H], vec![0u8; W * H]);
            let mut paint = |[x, y, w, h]: [usize; 4], color: [u8; 3], vision: u8, keyed: u8| {
                for i in (y..y + h).flat_map(|y| (x..x + w).map(move |x| y * W + x)) {
                    picture[4 * i..4 * i + 3].copy_from_slice(&color);
                    (before[i], after[i]) = (vision, keyed);
                }
            };
            paint([40, 20, 50, 60], [20, 20, 220], 255, 255);
            paint([45, 40, 40, 4], [118; 3], 255, 0);
            paint([50, 55, 20, 15], [WALL_GRAY; 3], 0, 0);
            if (4..6).contains(&frame) {
                paint([130, 10, 12, 12], [WALL_GRAY + 5; 3], 255, 255);
            }
            if (6..9).contains(&frame) {
                paint([92 + 4 * (frame - 6), 30, 8, 8], [200, 40, 20], 255, 255);
            }
            let mut yuv = Vec::new();
            yuv_from_bgra(&picture, &mut yuv);
            let plate = refiner.has_plate().then_some((&refiner, &yuv[..]));
            let keyed = Keyed {
                before,
                after,
                plate,
            };
            out.extend(mender.push(keyed, picture));
        }
        out.extend(mender.finish());
        for (frame, (matte, _)) in out.iter_mut().enumerate() {
            mender.clear_boxes(matte, frame);
        }
        let seen = (out.iter().enumerate())
            .map(|(frame, (matte, _))| {
                let thing = 96 + 4 * frame.clamp(6, 8) - 24;
                [(60, 42), (60, 62), (136, 16), (thing, 34)].map(|(x, y)| matte[y * W + x] >= HALF)
            })
            .collect();
        (seen, mender.report(), mender.marks)
    }

    #[test]
    fn holes_close_openings_stay_scraps_go_and_a_thrown_thing_is_kept_and_said() {
        let (seen, repairs, _) = run(Vec::new(), true);
        assert_eq!(seen.len(), 10);
        for (frame, [belt, window, scrap, thing]) in seen.into_iter().enumerate() {
            assert!(belt && !window && !scrap, "frame {frame}");
            assert_eq!(thing, (6..9).contains(&frame), "frame {frame}");
        }
        assert_eq!((repairs.filled, repairs.filled_frames), (10, 10));
        let [scrap] = &repairs.dropped[..] else {
            panic!("{repairs:?}")
        };
        assert_eq!(
            (scrap.first, scrap.last, scrap.at),
            (4, 5, [85.0, 1600.0 / 90.0])
        );
        let [thing] = &repairs.kept[..] else {
            panic!("{repairs:?}")
        };
        assert_eq!((thing.first, thing.last), (6, 8));
        // With no empty background to compare with, the belt still closes by its frames or its
        // color, and the window that is open in every frame stays open and is said.
        let (seen, repairs, _) = run(Vec::new(), false);
        assert!(seen.iter().all(|s| !s[1]));
        assert_eq!((repairs.open[0].first, repairs.open[0].last), (0, 9));
    }

    #[test]
    fn keep_and_drop_decide_in_their_own_frames() {
        let mark = |keep, area, frames| Mark {
            keep,
            area,
            frames,
            used: false,
        };
        let (seen, repairs, marks) = run(
            vec![
                mark(true, Area::Box([80.0, 5.0, 12.0, 25.0]), (0, 5)),
                mark(true, Area::Point([37.0, 69.0]), (2, 4)),
                mark(false, Area::Box([56.5, 30.0, 20.0, 20.0]), (7, 10)),
                mark(false, Area::Point([5.0, 5.0]), (0, 10)),
            ],
            true,
        );
        for (frame, [belt, window, scrap, thing]) in seen.into_iter().enumerate() {
            assert!(belt, "frame {frame}");
            assert_eq!(window, (2..4).contains(&frame), "frame {frame}");
            assert_eq!(scrap, frame == 4, "frame {frame}");
            assert_eq!(thing, frame == 6, "frame {frame}");
        }
        assert!(repairs.open.is_empty());
        let used: Vec<bool> = marks.iter().map(|m| m.used).collect();
        assert_eq!(used, [true, true, true, false]);
    }
}
