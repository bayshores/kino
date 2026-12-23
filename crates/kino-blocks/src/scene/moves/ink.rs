//! Where a camera can push into a letter, a shape or a picture until its ink fills the frame.
use crate::scene::style::Frame;
use kino_text::ShapedGlyph;

type Spot = [f64; 2];
type Polygon = Vec<Spot>;

/// Where a push fills the frame soonest, with the ink's width and height through that point.
/// At the scale `need` the whole frame, centered on it, is ink.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InkPoint {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub need: f64,
}

/// The commands of a glyph's outline, each with its numbers. The text engine writes these paths:
/// absolute commands, one letter each, numbers set apart by spaces or commas.
fn outline_commands(path: &str) -> Vec<(char, Vec<f64>)> {
    let mut commands: Vec<(char, Vec<f64>)> = Vec::new();
    let starts: Vec<usize> = path
        .char_indices()
        .filter(|(_, letter)| letter.is_ascii_alphabetic() && *letter != 'e')
        .map(|(index, _)| index)
        .collect();
    for (index, start) in starts.iter().enumerate() {
        let end = starts.get(index + 1).copied().unwrap_or(path.len());
        let numbers = path[start + 1..end]
            .split([' ', ','])
            .filter_map(|number| number.parse().ok())
            .collect();
        commands.push((path.as_bytes()[*start] as char, numbers));
    }
    commands
}

/// The outline of a glyph (in font units, y up) as closed polygons.
fn glyph_polygons(path: &str) -> Vec<Polygon> {
    let mut polygons = Vec::new();
    let mut points: Polygon = Vec::new();
    let mut at = [0.0, 0.0];
    for (letter, numbers) in outline_commands(path) {
        let spot = |index: usize| [numbers[index], numbers[index + 1]];
        match (letter, numbers.len()) {
            ('M', 2) => {
                if !points.is_empty() {
                    polygons.push(std::mem::take(&mut points));
                }
                at = spot(0);
                points.push(at);
            }
            ('L', 2) => {
                at = spot(0);
                points.push(at);
            }
            ('Q', 4) => {
                let (control, end) = (spot(0), spot(2));
                for step in 1..=6 {
                    let t = f64::from(step) / 6.0;
                    let u = 1.0 - t;
                    points.push([0, 1].map(|axis| {
                        u * u * at[axis] + 2.0 * u * t * control[axis] + t * t * end[axis]
                    }));
                }
                at = end;
            }
            ('C', 6) => {
                let (first, second, end) = (spot(0), spot(2), spot(4));
                for step in 1..=8 {
                    let t = f64::from(step) / 8.0;
                    let u = 1.0 - t;
                    points.push([0, 1].map(|axis| {
                        u.powi(3) * at[axis]
                            + 3.0 * u * u * t * first[axis]
                            + 3.0 * u * t * t * second[axis]
                            + t.powi(3) * end[axis]
                    }));
                }
                at = end;
            }
            ('Z', _) if !points.is_empty() => polygons.push(std::mem::take(&mut points)),
            _ => {}
        }
    }
    if !points.is_empty() {
        polygons.push(points);
    }
    polygons
}

/// Where a straight line crosses the polygons' edges: x values along y = `value` (axis 1), or
/// y values along x (axis 0), in order.
fn crossings(polygons: &[Polygon], axis: usize, value: f64) -> Vec<f64> {
    let other = 1 - axis;
    let mut found = Vec::new();
    for polygon in polygons {
        for (index, a) in polygon.iter().enumerate() {
            let b = polygon[(index + 1) % polygon.len()];
            if (a[axis] <= value) != (b[axis] <= value) {
                found.push(
                    a[other] + ((value - a[axis]) / (b[axis] - a[axis])) * (b[other] - a[other]),
                );
            }
        }
    }
    found.sort_by(f64::total_cmp);
    found
}

/// Inside the ink: an odd number of edges to its right.
fn inside_ink(polygons: &[Polygon], x: f64, y: f64) -> bool {
    let right = crossings(polygons, 1, y)
        .into_iter()
        .filter(|value| *value > x);
    right.count() % 2 == 1
}

/// The least scale at which a frame-shaped box centered on (x, y) lies wholly inside the ink,
/// checked at points around its edge; None when no scale does. `unit` is pixels per ink unit.
pub(crate) fn cover_scale(
    inside: &dyn Fn(f64, f64) -> bool,
    x: f64,
    y: f64,
    frame: Frame,
    unit: f64,
) -> Option<f64> {
    let fits = |scale: f64| {
        let half_width = frame.width / (2.0 * scale * unit);
        let half_height = frame.height / (2.0 * scale * unit);
        (0..=8).all(|step| {
            let along = -1.0 + f64::from(step) / 4.0;
            inside(x + along * half_width, y - half_height)
                && inside(x + along * half_width, y + half_height)
                && inside(x - half_width, y + along * half_height)
                && inside(x + half_width, y + along * half_height)
        })
    };
    let (mut low, mut high) = (1.0_f64, 4000.0_f64);
    if !fits(high) {
        return None;
    }
    for _ in 0..30 {
        let middle = (low * high).sqrt();
        if fits(middle) {
            high = middle;
        } else {
            low = middle;
        }
    }
    Some(high)
}

/// Scans polygons for the point where a push fills the frame soonest, in their own units.
fn scan(polygons: &[Polygon], frame: Frame, unit: f64) -> Option<InkPoint> {
    let heights = || polygons.iter().flatten().map(|spot| spot[1]);
    let low = heights().min_by(f64::total_cmp)?;
    let high = heights().max_by(f64::total_cmp)?;
    let inside = |x: f64, y: f64| inside_ink(polygons, x, y);
    let mut best: Option<InkPoint> = None;
    for step in 2..=18 {
        let y = low + ((high - low) * f64::from(step)) / 20.0;
        for across in crossings(polygons, 1, y).as_chunks::<2>().0 {
            let x = (across[0] + across[1]) / 2.0;
            let down = crossings(polygons, 0, x);
            let Some(pair) = down
                .as_chunks::<2>()
                .0
                .iter()
                .find(|pair| pair[0] <= y && pair[1] >= y)
            else {
                continue;
            };
            // The middle of the ink down through x too, so its edge is as far above as below.
            let middle = (pair[0] + pair[1]) / 2.0;
            let Some(need) = cover_scale(&inside, x, middle, frame, unit) else {
                continue;
            };
            if best.is_none_or(|best| need < best.need) {
                best = Some(InkPoint {
                    x,
                    y: middle,
                    width: across[1] - across[0],
                    height: pair[1] - pair[0],
                    need,
                });
            }
        }
    }
    best
}

/// The point inside a laid-out glyph (in its text layer's own pixels) where pushing in fills the
/// frame soonest; None when the glyph has no outline.
pub(crate) fn ink_point(glyph: &ShapedGlyph, frame: Frame) -> Option<InkPoint> {
    let best = scan(&glyph_polygons(&glyph.outline.svg_path), frame, glyph.scale)?;
    Some(InkPoint {
        x: glyph.x + best.x * glyph.scale,
        y: glyph.y - best.y * glyph.scale,
        width: best.width * glyph.scale,
        height: best.height * glyph.scale,
        need: best.need,
    })
}

/// A test for whether a point (in the text layer's own pixels) is inside a glyph's ink.
pub(crate) fn glyph_inside(glyph: &ShapedGlyph) -> impl Fn(f64, f64) -> bool + use<> {
    let polygons = glyph_polygons(&glyph.outline.svg_path);
    let (left, baseline, scale) = (glyph.x, glyph.y, glyph.scale);
    move |x, y| inside_ink(&polygons, (x - left) / scale, (baseline - y) / scale)
}

/// The same for closed outlines in pixels (y down), such as a path's or a shape's.
pub struct OutlineInk {
    pub best: Option<InkPoint>,
    polygons: Vec<Polygon>,
}

impl OutlineInk {
    pub fn of(polygons: Vec<Polygon>, frame: Frame) -> Self {
        Self {
            best: scan(&polygons, frame, 1.0),
            polygons,
        }
    }

    pub fn inside(&self, x: f64, y: f64) -> bool {
        inside_ink(&self.polygons, x, y)
    }
}

/// Which cells of a picture are mostly opaque, row by row.
#[derive(Debug, Clone, PartialEq)]
pub struct AlphaGrid {
    pub columns: usize,
    pub rows: usize,
    pub solid: Vec<bool>,
}

impl AlphaGrid {
    /// Whether the cell under a point of a `width` by `height` box is mostly opaque.
    pub fn inside(&self, width: f64, height: f64, x: f64, y: f64) -> bool {
        let column = ((x / width) * self.columns as f64).floor();
        let row = ((y / height) * self.rows as f64).floor();
        column >= 0.0
            && row >= 0.0
            && column < self.columns as f64
            && row < self.rows as f64
            && self.solid[row as usize * self.columns + column as usize]
    }

    /// The same search over a picture's grid stretched over a box: every solid cell's middle.
    pub fn best(&self, width: f64, height: f64, frame: Frame) -> Option<InkPoint> {
        let inside = |x: f64, y: f64| self.inside(width, height, x, y);
        let mut best: Option<InkPoint> = None;
        for (index, _) in self.solid.iter().enumerate().filter(|(_, solid)| **solid) {
            let (column, row) = (index % self.columns, index / self.columns);
            let x = ((column as f64 + 0.5) / self.columns as f64) * width;
            let y = ((row as f64 + 0.5) / self.rows as f64) * height;
            if let Some(need) = cover_scale(&inside, x, y, frame, 1.0)
                && best.is_none_or(|best| need < best.need)
            {
                best = Some(InkPoint {
                    x,
                    y,
                    width: 0.0,
                    height: 0.0,
                    need,
                });
            }
        }
        best
    }
}
