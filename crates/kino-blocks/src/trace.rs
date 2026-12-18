//! Turns a picture (RGBA bytes) into flat-color vector shapes: the port of `engine/traceImage.js`
//! (the trace_image op's engine part). Steps:
//!   1. quantize: k-means on a 5-bit color histogram (deterministic seeding: count x distance),
//!   2. one 3x3 majority pass on the color labels (JPEG noise and anti-aliased fringes),
//!   3. the background color (auto: the color on most of the region's border) is dropped,
//!   4. connected regions (4-neighbors); regions under `min_area` join their most common neighbor,
//!   5. each region's border is followed along pixel edges into closed loops (outer + holes),
//!   6. loops become edge midpoints (no staircase), are simplified (Douglas-Peucker) and drawn as
//!      smooth cubic curves (Catmull-Rom handles) with sharp corners kept.
//!
//! Output paths are in the caller's coordinates (the region's own pixels times `scale`). Numbers,
//! order and rounding follow the JavaScript, so the same pixels give the same path strings.

use std::collections::HashMap;
use std::fmt::Write as _;

const BITS: u32 = 5;
const SHIFT: u32 = 8 - BITS;
const SIDE: usize = 1 << BITS;
const BUCKETS: usize = SIDE * SIDE * SIDE;

/// Mean color error (RGB distance, 0 to 441) under which a quantized picture reads as flat art.
/// Guess from JPEG frames of flat art (6 to 12 at 4 colors); a photo stays over 20 even at 12.
pub const FLAT_ERROR: f64 = 16.0;

/// A turn sharper than this (degrees) keeps a corner instead of a curve. Guess: lettering corners
/// are 80 to 100 degrees, sampled curves turn under 45 degrees between kept points.
const CORNER: f64 = 62.0;

/// Thinner than this (2 x area / border length, in traced pixels) a region is the anti-aliased band
/// along an edge between two colors, not a drawn line (measured: a 1 px band reads 1.0, a 2 px ink
/// line 3.9).
const THIN: f64 = 1.6;

/// Which color is the ground the art sits on (dropped from the result).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TraceBackground {
    /// The color on most of the picture's border (frame bars excluded).
    #[default]
    Auto,
    /// Keep every color.
    None,
    /// The palette color nearest this one.
    Color([u8; 3]),
}

/// Options for [`trace_regions`]; the defaults match the JavaScript.
#[derive(Debug, Clone, PartialEq)]
pub struct TraceOptions {
    /// Palette size, 2 to 12.
    pub colors: usize,
    /// Curve smoothing, 0 (straight lines) to 2.
    pub smooth: f64,
    /// Smallest shape kept, in output px squared.
    pub min_area: f64,
    pub background: TraceBackground,
    /// Output px per input px.
    pub scale: f64,
    /// Keep holes of every color (for strokes).
    pub outline: bool,
    pub max_points: usize,
    pub max_paths: usize,
}

impl Default for TraceOptions {
    fn default() -> Self {
        Self {
            colors: 4,
            smooth: 1.0,
            // A speck of 4x4 scene pixels is JPEG noise, not a drawn shape (guess).
            min_area: 16.0,
            background: TraceBackground::Auto,
            scale: 1.0,
            outline: false,
            // Caps that keep one trace a few hundred kilobytes at most (guesses: a lettered word
            // measured 600 to 1,500 points at tolerance 0.7, a cel-shaded hand 25 regions).
            max_points: 4000,
            max_paths: 60,
        }
    }
}

/// One traced shape: path data, its `#rrggbb` color, area in output px squared and point count.
#[derive(Debug, Clone, PartialEq)]
pub struct TracedPath {
    pub d: String,
    pub color: String,
    pub area: f64,
    pub points: usize,
}

/// What to try when the picture does not read as flat art at the asked colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceSuggest {
    /// No colors value reads as flat: a photo.
    Photo,
    /// The fewest colors that do.
    Colors(usize),
}

/// The result of [`trace_regions`].
#[derive(Debug, Clone, PartialEq)]
pub struct TraceResult {
    pub paths: Vec<TracedPath>,
    pub background: Option<String>,
    pub error: f64,
    pub suggest: Option<TraceSuggest>,
    pub regions: usize,
    pub dropped: usize,
    pub tolerance: f64,
    pub palette: Vec<String>,
}

type Point = [f64; 2];

/// JavaScript `Math.round`: halves round up (toward positive infinity).
fn js_round(v: f64) -> f64 {
    let f = v.floor();
    if v - f >= 0.5 { f + 1.0 } else { f }
}

/// A number as JavaScript prints it in a template string (shortest form, no "-0").
fn num(v: f64) -> String {
    if v == 0.0 {
        "0".to_string()
    } else {
        format!("{v}")
    }
}

/// JavaScript `Math.hypot` for two values, computed the way V8 does (scaled, compensated sum).
fn hypot(a: f64, b: f64) -> f64 {
    let (a, b) = (a.abs(), b.abs());
    if a.is_infinite() || b.is_infinite() {
        return f64::INFINITY;
    }
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    let max = a.max(b);
    if max == 0.0 {
        return 0.0;
    }
    let (mut sum, mut compensation) = (0.0_f64, 0.0_f64);
    for value in [a, b] {
        let n = value / max;
        let summand = n * n - compensation;
        let preliminary = sum + summand;
        compensation = (preliminary - sum) - summand;
        sum = preliminary;
    }
    sum.sqrt() * max
}

fn hex(c: &[f64; 3]) -> String {
    let channel = |v: f64| js_round(v.clamp(0.0, 255.0)) as u8;
    format!(
        "#{:02x}{:02x}{:02x}",
        channel(c[0]),
        channel(c[1]),
        channel(c[2])
    )
}

fn bucket_of(r: u8, g: u8, b: u8) -> usize {
    (((r >> SHIFT) as usize) << (2 * BITS))
        | (((g >> SHIFT) as usize) << BITS)
        | (b >> SHIFT) as usize
}

struct Bucket {
    n: f64,
    c: [f64; 3],
    b: usize,
}

fn histogram(data: &[u8]) -> Vec<Bucket> {
    let mut count = vec![0.0_f64; BUCKETS];
    let mut sum = vec![0.0_f64; BUCKETS * 3];
    let mut i = 0;
    while i + 3 < data.len() {
        if data[i + 3] >= 128 {
            let b = bucket_of(data[i], data[i + 1], data[i + 2]);
            count[b] += 1.0;
            sum[b * 3] += data[i] as f64;
            sum[b * 3 + 1] += data[i + 1] as f64;
            sum[b * 3 + 2] += data[i + 2] as f64;
        }
        i += 4;
    }
    (0..BUCKETS)
        .filter(|&b| count[b] != 0.0)
        .map(|b| Bucket {
            n: count[b],
            c: [
                sum[b * 3] / count[b],
                sum[b * 3 + 1] / count[b],
                sum[b * 3 + 2] / count[b],
            ],
            b,
        })
        .collect()
}

fn dist2(a: &[f64; 3], b: &[f64; 3]) -> f64 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}

struct Quantized {
    centers: Vec<[f64; 3]>,
    /// Mean RGB distance of each pixel to its center.
    error: f64,
    /// The center index per histogram bucket, -1 for unused buckets.
    lookup: Vec<i32>,
}

/// k-means on the histogram.
fn quantize(used: &[Bucket], k: usize) -> Quantized {
    let mut lookup = vec![-1_i32; BUCKETS];
    let Some(first) = used
        .iter()
        .reduce(|best, item| if item.n > best.n { item } else { best })
    else {
        return Quantized {
            centers: vec![[0.0; 3]],
            error: 0.0,
            lookup,
        };
    };
    let mut centers = vec![first.c];
    while centers.len() < k {
        let mut best: Option<&Bucket> = None;
        let mut score = 0.0;
        for item in used {
            let d = centers
                .iter()
                .map(|c| dist2(c, &item.c))
                .fold(f64::INFINITY, f64::min);
            if d * item.n > score {
                score = d * item.n;
                best = Some(item);
            }
        }
        match best {
            Some(item) if score != 0.0 => centers.push(item.c),
            _ => break,
        }
    }
    let mut owner = vec![0_usize; used.len()];
    for _ in 0..12 {
        let mut sums = vec![[0.0_f64; 4]; centers.len()];
        for (i, item) in used.iter().enumerate() {
            let (mut pick, mut near) = (0, f64::INFINITY);
            for (j, center) in centers.iter().enumerate() {
                let d = dist2(center, &item.c);
                if d < near {
                    near = d;
                    pick = j;
                }
            }
            owner[i] = pick;
            let s = &mut sums[pick];
            s[0] += item.c[0] * item.n;
            s[1] += item.c[1] * item.n;
            s[2] += item.c[2] * item.n;
            s[3] += item.n;
        }
        for (center, s) in centers.iter_mut().zip(&sums) {
            if s[3] != 0.0 {
                *center = [s[0] / s[3], s[1] / s[3], s[2] / s[3]];
            }
        }
    }
    let (mut error, mut total) = (0.0, 0.0);
    for (i, item) in used.iter().enumerate() {
        error += dist2(&centers[owner[i]], &item.c).sqrt() * item.n;
        total += item.n;
        lookup[item.b] = owner[i] as i32;
    }
    Quantized {
        centers,
        error: if total != 0.0 { error / total } else { 0.0 },
        lookup,
    }
}

fn labels_of(data: &[u8], width: usize, height: usize, lookup: &[i32]) -> Vec<i32> {
    (0..width * height)
        .map(|p| {
            let i = p * 4;
            match data.get(i..i + 4) {
                Some(px) if px[3] >= 128 => lookup[bucket_of(px[0], px[1], px[2])],
                _ => -1,
            }
        })
        .collect()
}

/// One 3x3 majority pass: a pixel takes the label most of its neighborhood has when that is 5+ of 9.
fn majority(labels: &[i32], width: usize, height: usize, k: usize) -> Vec<i32> {
    let mut out = labels.to_vec();
    let mut counts = vec![0_i32; k + 1];
    for y in 1..height.saturating_sub(1) {
        for x in 1..width.saturating_sub(1) {
            counts.fill(0);
            let (mut best, mut top) = (-1, 0);
            for dy in 0..3 {
                for dx in 0..3 {
                    let l = labels[(y + dy - 1) * width + x + dx - 1] + 1;
                    counts[l as usize] += 1;
                    if counts[l as usize] > top {
                        top = counts[l as usize];
                        best = l - 1;
                    }
                }
            }
            if top >= 5 {
                out[y * width + x] = best;
            }
        }
    }
    out
}

/// The pixel indices of the region's four sides: top, bottom, left, right.
fn sides_of(width: usize, height: usize) -> [Vec<usize>; 4] {
    [
        (0..width).collect(),
        (0..width).map(|x| (height - 1) * width + x).collect(),
        (0..height).map(|y| y * width).collect(),
        (0..height).map(|y| y * width + width - 1).collect(),
    ]
}

/// Sides that are one color end to end while another side is not: a letterbox or pillar bar of the
/// frame, not the ground the art sits on. Measured on a 960x540 title card with 10 px black bars:
/// counting the bars made black the ground and dropped the title words.
fn bar_sides(labels: &[i32], sides: &[Vec<usize>; 4]) -> [bool; 4] {
    let uniform = sides.each_ref().map(|side| match side.first() {
        Some(&first) => side.iter().all(|&p| labels[p] == labels[first]),
        None => true,
    });
    if uniform.iter().all(|&u| u) {
        [false; 4]
    } else {
        uniform
    }
}

fn border_label(labels: &[i32], width: usize, height: usize, k: usize) -> i32 {
    let mut counts = vec![0_i32; k + 1];
    let sides = sides_of(width, height);
    let bars = bar_sides(labels, &sides);
    for (side, bar) in sides.iter().zip(bars) {
        if !bar {
            for &p in side {
                counts[(labels[p] + 1) as usize] += 1;
            }
        }
    }
    let mut best = 0;
    for l in 1..=k {
        if counts[l] > counts[best] {
            best = l;
        }
    }
    best as i32 - 1
}

struct Region {
    label: i32,
    pixels: Vec<usize>,
}

/// Connected regions (4-neighbors) of the same label: the region per pixel and the region list.
fn regions_of(labels: &[i32], width: usize, height: usize) -> (Vec<i32>, Vec<Region>) {
    let mut region = vec![-1_i32; width * height];
    let mut list: Vec<Region> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    for start in 0..labels.len() {
        if region[start] != -1 {
            continue;
        }
        let label = labels[start];
        let id = list.len() as i32;
        let mut pixels = Vec::new();
        stack.push(start);
        region[start] = id;
        while let Some(p) = stack.pop() {
            pixels.push(p);
            let x = p % width;
            let y = p / width;
            let mut visit = |q: usize, stack: &mut Vec<usize>| {
                if region[q] == -1 && labels[q] == label {
                    region[q] = id;
                    stack.push(q);
                }
            };
            if x > 0 {
                visit(p - 1, &mut stack);
            }
            if x < width - 1 {
                visit(p + 1, &mut stack);
            }
            if y > 0 {
                visit(p - width, &mut stack);
            }
            if y < height - 1 {
                visit(p + width, &mut stack);
            }
        }
        list.push(Region { label, pixels });
    }
    (region, list)
}

/// Regions under `min` pixels, or thin bands, take the label most of their outside neighbors have.
fn merge_small(
    labels: &mut [i32],
    width: usize,
    height: usize,
    min: f64,
    k: usize,
) -> (Vec<i32>, Vec<Region>) {
    let len = labels.len() as i64;
    let w = width as i64;
    for _ in 0..3 {
        let (region, list) = regions_of(labels, width, height);
        let mut changed = false;
        for (id, item) in list.iter().enumerate() {
            let mut counts = vec![0_i32; k + 1];
            let mut border = 0_usize;
            for &p in &item.pixels {
                let x = p % width;
                let p = p as i64;
                let near = [
                    if x > 0 { p - 1 } else { -1 },
                    if x < width - 1 { p + 1 } else { -1 },
                    p - w,
                    p + w,
                ];
                for q in near {
                    if q >= 0 && q < len && region[q as usize] != id as i32 {
                        counts[(labels[q as usize] + 1) as usize] += 1;
                        border += 1;
                    }
                }
            }
            let size = item.pixels.len() as f64;
            if size >= min && (border == 0 || (2.0 * size) / border as f64 >= THIN) {
                continue;
            }
            let (mut best, mut top) = (-1, 0);
            for (l, &count) in counts.iter().enumerate() {
                if count > top {
                    top = count;
                    best = l as i32 - 1;
                }
            }
            if top != 0 {
                for &p in &item.pixels {
                    labels[p] = best;
                }
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    regions_of(labels, width, height)
}

struct Edge {
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
    outside: i64,
    used: bool,
}

struct Loop {
    points: Vec<Point>,
    area: f64,
    outside: i64,
}

/// The closed loops along the region's pixel edges, inside on the right (y down): outer loops have
/// a positive area, holes a negative one. Each loop keeps the pixel just outside its first edge.
fn loops_of(pixels: &[usize], id: i32, region: &[i32], width: usize, height: usize) -> Vec<Loop> {
    let mut edges: Vec<Edge> = Vec::new();
    let mut from: HashMap<i64, Vec<usize>> = HashMap::new();
    let stride = width as i64 + 1;
    let mut add = |x0: i64, y0: i64, x1: i64, y1: i64, outside: i64| {
        from.entry(y0 * stride + x0).or_default().push(edges.len());
        edges.push(Edge {
            x0,
            y0,
            x1,
            y1,
            outside,
            used: false,
        });
    };
    for &p in pixels {
        let (x, y) = (p % width, p / width);
        let (xi, yi) = (x as i64, y as i64);
        if y == 0 || region[p - width] != id {
            add(
                xi,
                yi,
                xi + 1,
                yi,
                if y == 0 { -1 } else { (p - width) as i64 },
            );
        }
        if x == width - 1 || region[p + 1] != id {
            let outside = if x == width - 1 { -1 } else { (p + 1) as i64 };
            add(xi + 1, yi, xi + 1, yi + 1, outside);
        }
        if y == height - 1 || region[p + width] != id {
            let outside = if y == height - 1 {
                -1
            } else {
                (p + width) as i64
            };
            add(xi + 1, yi + 1, xi, yi + 1, outside);
        }
        if x == 0 || region[p - 1] != id {
            add(xi, yi + 1, xi, yi, if x == 0 { -1 } else { (p - 1) as i64 });
        }
    }
    let mut loops = Vec::new();
    for first in 0..edges.len() {
        if edges[first].used {
            continue;
        }
        let mut points: Vec<[i64; 2]> = Vec::new();
        let mut current = Some(first);
        while let Some(index) = current {
            if edges[index].used {
                break;
            }
            edges[index].used = true;
            let edge = &edges[index];
            points.push([edge.x0, edge.y0]);
            let (dx, dy) = (edge.x1 - edge.x0, edge.y1 - edge.y0);
            // At a corner shared by two diagonal pixels, turn right first: the loop hugs one pixel,
            // so diagonal neighbors stay apart (4-neighbor regions).
            let rank = |item: &Edge| {
                let (ex, ey) = (item.x1 - item.x0, item.y1 - item.y0);
                if ex == -dy && ey == dx {
                    0
                } else if ex == dx && ey == dy {
                    1
                } else {
                    2
                }
            };
            current = from
                .get(&(edge.y1 * stride + edge.x1))
                .into_iter()
                .flatten()
                .copied()
                .filter(|&i| !edges[i].used)
                .min_by_key(|&i| rank(&edges[i]));
        }
        let mut area = 0_i64;
        for (i, &[x0, y0]) in points.iter().enumerate() {
            let [x1, y1] = points[(i + 1) % points.len()];
            area += x0 * y1 - x1 * y0;
        }
        if points.len() >= 4 {
            loops.push(Loop {
                points: points.iter().map(|&[x, y]| [x as f64, y as f64]).collect(),
                area: area as f64 / 2.0,
                outside: edges[first].outside,
            });
        }
    }
    loops
}

fn distance_to_segment(p: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let length = dx * dx + dy * dy;
    let t = if length != 0.0 {
        (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / length).clamp(0.0, 1.0)
    } else {
        0.0
    };
    hypot(p[0] - a[0] - t * dx, p[1] - a[1] - t * dy)
}

/// Douglas-Peucker on an open polyline: the points kept within `tolerance`.
fn simplify_open(points: &[Point], tolerance: f64) -> Vec<Point> {
    if points.len() < 3 {
        return points.to_vec();
    }
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    let mut stack = vec![(0, points.len() - 1)];
    while let Some((a, b)) = stack.pop() {
        let (mut far, mut most) = (None, tolerance);
        for i in a + 1..b {
            let d = distance_to_segment(points[i], points[a], points[b]);
            if d > most {
                most = d;
                far = Some(i);
            }
        }
        if let Some(far) = far {
            keep[far] = true;
            stack.push((a, far));
            stack.push((far, b));
        }
    }
    points
        .iter()
        .zip(keep)
        .filter_map(|(&p, k)| k.then_some(p))
        .collect()
}

/// Edge midpoints (a straight 45 degree run stays straight), then Douglas-Peucker on the closed loop.
fn simplify_loop(points: &[Point], tolerance: f64) -> Vec<Point> {
    let n = points.len();
    let mids: Vec<Point> = (0..n)
        .map(|i| {
            let ([x, y], [nx, ny]) = (points[i], points[(i + 1) % n]);
            [(x + nx) / 2.0, (y + ny) / 2.0]
        })
        .collect();
    let (mut far, mut most) = (0, -1.0);
    for (i, mid) in mids.iter().enumerate().skip(1) {
        let d = hypot(mid[0] - mids[0][0], mid[1] - mids[0][1]);
        if d > most {
            most = d;
            far = i;
        }
    }
    let first = simplify_open(&mids[..=far], tolerance);
    let mut tail = mids[far..].to_vec();
    tail.push(mids[0]);
    let second = simplify_open(&tail, tolerance);
    let mut out = first[..first.len() - 1].to_vec();
    out.extend_from_slice(&second[..second.len() - 1]);
    out
}

fn round1(v: f64) -> String {
    num(js_round(v * 10.0) / 10.0)
}

/// A closed loop as path data: lines at smooth 0, cubic curves through every point otherwise, with
/// zero handles where the loop turns sharper than CORNER.
fn loop_path(points: &[Point], scale: f64, smooth: f64) -> String {
    let n = points.len();
    let p: Vec<Point> = points
        .iter()
        .map(|&[x, y]| [x * scale, y * scale])
        .collect();
    let mut d = format!("M{} {}", round1(p[0][0]), round1(p[0][1]));
    if smooth <= 0.0 || n < 3 {
        for point in &p[1..] {
            let _ = write!(d, "L{} {}", round1(point[0]), round1(point[1]));
        }
        d.push('Z');
        return d;
    }
    let corner: Vec<bool> = (0..n)
        .map(|i| {
            let (a, point, b) = (p[(i + n - 1) % n], p[i], p[(i + 1) % n]);
            let u = [point[0] - a[0], point[1] - a[1]];
            let v = [b[0] - point[0], b[1] - point[1]];
            let lengths = hypot(u[0], u[1]) * hypot(v[0], v[1]);
            let lengths = if lengths == 0.0 || lengths.is_nan() {
                1.0
            } else {
                lengths
            };
            let cos = (u[0] * v[0] + u[1] * v[1]) / lengths;
            cos.clamp(-1.0, 1.0).acos() * 180.0 / std::f64::consts::PI > CORNER
        })
        .collect();
    let handle = |i: usize, sign: f64| -> Point {
        if corner[i] {
            return p[i];
        }
        let (a, b) = (p[(i + n - 1) % n], p[(i + 1) % n]);
        let k = (smooth / 6.0) * sign;
        [p[i][0] + (b[0] - a[0]) * k, p[i][1] + (b[1] - a[1]) * k]
    };
    for i in 0..n {
        let j = (i + 1) % n;
        let (c1, c2) = (handle(i, 1.0), handle(j, -1.0));
        let _ = write!(
            d,
            "C{} {} {} {} {} {}",
            round1(c1[0]),
            round1(c1[1]),
            round1(c2[0]),
            round1(c2[1]),
            round1(p[j][0]),
            round1(p[j][1])
        );
    }
    d.push('Z');
    d
}

struct Shape {
    label: i32,
    area: f64,
    loops: Vec<Loop>,
}

/// Traces RGBA `rgba` (`width` x `height`) into flat-color shapes: JS `traceImage`.
pub fn trace_regions(
    rgba: &[u8],
    width: usize,
    height: usize,
    options: &TraceOptions,
) -> TraceResult {
    let colors = options.colors.clamp(2, 12);
    let scale = options.scale;
    let smooth = options.smooth.clamp(0.0, 2.0);
    let min_pixels = (options.min_area / (scale * scale)).max(1.0);
    let (max_points, max_paths) = (options.max_points, options.max_paths);
    let used = histogram(rgba);
    let quantized = quantize(&used, colors);
    let k = quantized.centers.len();
    if width == 0 || height == 0 {
        return TraceResult {
            paths: Vec::new(),
            background: None,
            error: js_round(quantized.error * 10.0) / 10.0,
            suggest: None,
            regions: 0,
            dropped: 0,
            tolerance: 0.7,
            palette: quantized.centers.iter().map(hex).collect(),
        };
    }
    let mut labels = majority(
        &labels_of(rgba, width, height, &quantized.lookup),
        width,
        height,
        k,
    );
    let auto = options.background == TraceBackground::Auto;
    let background: i32 = match options.background {
        TraceBackground::Auto => border_label(&labels, width, height, k),
        TraceBackground::None => -1,
        TraceBackground::Color(rgb) => {
            let want = rgb.map(f64::from);
            let mut best = 0;
            for (i, c) in quantized.centers.iter().enumerate() {
                if dist2(c, &want) < dist2(&quantized.centers[best], &want) {
                    best = i;
                }
            }
            best as i32
        }
    };
    let raw_regions = regions_of(&labels, width, height).1.len();
    let (region, list) = merge_small(&mut labels, width, height, min_pixels, k);
    // A suggestion when the picture does not read as flat at this colors value: the fewest colors
    // that do, or none (a photo).
    let suggest = (quantized.error > FLAT_ERROR).then(|| {
        (2..=12)
            .find(|&n| n != colors && quantize(&used, n).error <= FLAT_ERROR)
            .map_or(TraceSuggest::Photo, TraceSuggest::Colors)
    });
    // With the ground found automatically, a frame bar (a whole side of one color) is dropped too.
    let sides = sides_of(width, height);
    let mut bar_regions: Vec<i32> = Vec::new();
    if auto {
        for (side, bar) in sides.iter().zip(bar_sides(&labels, &sides)) {
            let first = region[side[0]];
            if bar && side.iter().all(|&p| region[p] == first) && !bar_regions.contains(&first) {
                bar_regions.push(first);
            }
        }
    }
    let mut shapes: Vec<Shape> = Vec::new();
    for (id, item) in list.iter().enumerate() {
        let id = id as i32;
        if item.label == background
            || item.label < 0
            || (item.pixels.len() as f64) < min_pixels
            || bar_regions.contains(&id)
        {
            continue;
        }
        let loops = loops_of(&item.pixels, id, &region, width, height);
        // A hole stays a hole where the background shows through it (or always, for outlines); a
        // hole filled by another color is covered by that smaller shape, drawn later.
        let area = loops
            .iter()
            .filter(|l| l.area > 0.0)
            .map(|l| l.area)
            .sum::<f64>();
        let (outer, rest): (Vec<Loop>, Vec<Loop>) = loops.into_iter().partition(|l| l.area > 0.0);
        let holes = rest.into_iter().filter(|l| {
            l.area < 0.0
                && (options.outline || l.outside < 0 || labels[l.outside as usize] == background)
        });
        shapes.push(Shape {
            label: item.label,
            area,
            loops: outer.into_iter().chain(holes).collect(),
        });
    }
    shapes.sort_by(|a, b| b.area.total_cmp(&a.area));
    let dropped = shapes.len().saturating_sub(max_paths);
    shapes.truncate(max_paths);
    // Tolerance 0.7 input px (guess: under one pixel keeps letter serifs); raised until under
    // max_points.
    let mut tolerance = 0.7;
    let mut simplified: Vec<Vec<Vec<Point>>> = Vec::new();
    for _ in 0..10 {
        simplified = shapes
            .iter()
            .map(|shape| {
                shape
                    .loops
                    .iter()
                    .map(|l| simplify_loop(&l.points, tolerance))
                    .filter(|l| l.len() >= 3)
                    .collect()
            })
            .collect();
        let total: usize = simplified.iter().flatten().map(Vec::len).sum();
        if total <= max_points {
            break;
        }
        tolerance *= 1.5;
    }
    let paths = shapes
        .iter()
        .zip(&simplified)
        .map(|(shape, loops)| TracedPath {
            d: loops.iter().map(|l| loop_path(l, scale, smooth)).collect(),
            color: hex(&quantized.centers[shape.label as usize]),
            area: js_round(shape.area * scale * scale),
            points: loops.iter().map(Vec::len).sum(),
        })
        .filter(|path| path.points >= 3)
        .collect();
    TraceResult {
        paths,
        background: (background >= 0).then(|| hex(&quantized.centers[background as usize])),
        error: js_round(quantized.error * 10.0) / 10.0,
        suggest,
        regions: raw_regions,
        dropped,
        tolerance: js_round(tolerance * 100.0) / 100.0,
        palette: quantized.centers.iter().map(hex).collect(),
    }
}

/// The traced shapes as one SVG document (a group named `name`): JS `traceSvg`.
pub fn traced_svg(
    result: &TraceResult,
    width: f64,
    height: f64,
    name: &str,
    outline: bool,
    stroke_width: f64,
) -> String {
    let mut escaped = String::with_capacity(name.len());
    for c in name.chars() {
        match c {
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '&' => escaped.push_str("&amp;"),
            '"' => escaped.push_str("&quot;"),
            _ => escaped.push(c),
        }
    }
    let (w, h) = (num(width), num(height));
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\"><g id=\"{escaped}\">"
    );
    for path in &result.paths {
        if outline {
            let _ = write!(
                svg,
                "<path d=\"{}\" fill=\"none\" stroke=\"{}\" stroke-width=\"{}\" stroke-linejoin=\"round\"/>",
                path.d,
                path.color,
                num(stroke_width)
            );
        } else {
            let _ = write!(
                svg,
                "<path d=\"{}\" fill=\"{}\" fill-rule=\"evenodd\"/>",
                path.d, path.color
            );
        }
    }
    svg.push_str("</g></svg>");
    svg
}

#[cfg(test)]
mod tests {
    use super::*;

    /// White ground, a red rectangle, a blue ring (white shows through its hole) and a 3x3 green
    /// speck that the majority pass and the small-region merge remove.
    fn shapes_picture() -> Vec<u8> {
        let (w, h) = (40, 30);
        let mut data = vec![0_u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let mut c = [255, 255, 255];
                if (4..16).contains(&x) && (4..14).contains(&y) {
                    c = [220, 30, 40];
                }
                let d2 = (x as f64 + 0.5 - 28.0).powi(2) + (y as f64 + 0.5 - 16.0).powi(2);
                if d2 <= 81.0 && d2 > 16.0 {
                    c = [30, 60, 200];
                }
                if (2..5).contains(&x) && (24..27).contains(&y) {
                    c = [20, 160, 60];
                }
                let i = (y * w + x) * 4;
                data[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
        data
    }

    /// A gradient that does not read as flat art, with a transparent corner.
    fn gradient_picture() -> Vec<u8> {
        let (w, h) = (24, 16);
        let mut data = vec![0_u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let alpha = if x == 0 && y < 3 { 0 } else { 255 };
                data[i..i + 4].copy_from_slice(&[
                    (x * 10) as u8,
                    (y * 15) as u8,
                    ((x * y * 7) % 256) as u8,
                    alpha,
                ]);
            }
        }
        data
    }

    // Expected values: engine/traceImage.js run in Node on the same pixels.
    #[test]
    fn trace_regions_matches_the_javascript() {
        let picture = shapes_picture();
        let a = trace_regions(&picture, 40, 30, &TraceOptions::default());
        assert_eq!(a.background.as_deref(), Some("#ffffff"));
        assert_eq!(a.palette, ["#ffffff", "#1e3cc8", "#dc1e28", "#14a03c"]);
        assert_eq!(
            (a.error, a.suggest, a.regions, a.dropped, a.tolerance),
            (0.0, None, 5, 0, 0.7)
        );
        let got: Vec<_> = a
            .paths
            .iter()
            .map(|p| (p.color.as_str(), p.area, p.points))
            .collect();
        assert_eq!(got, [("#1e3cc8", 256.0, 20), ("#dc1e28", 116.0, 8)]);
        // The ring's hole is a second loop.
        assert_eq!(a.paths[0].d.matches('M').count(), 2);
        assert_eq!(
            a.paths[0].d,
            "M25.5 7C27.3 6.3 29.3 6.8 30.5 7C31.7 7.2 31.4 6.9 32.5 8C33.6 9.1 36.3 11.8 37 13.5C37.8 15.3 37.2 17.3 37 18.5C36.8 19.7 37.1 19.4 36 20.5C34.9 21.6 32.3 24.3 30.5 25C28.8 25.8 26.7 25.2 25.5 25C24.3 24.8 24.6 25.1 23.5 24C22.4 22.9 19.8 20.3 19 18.5C18.3 16.8 18.8 14.7 19 13.5C19.2 12.3 18.9 12.6 20 11.5C21.1 10.4 23.8 7.8 25.5 7ZM26 12.5C25.1 12.9 24.3 13.7 24 14.5C23.7 15.3 23.6 16.6 24 17.5C24.4 18.4 25.6 19.6 26.5 20C27.4 20.4 28.6 20.4 29.5 20C30.4 19.6 31.6 18.4 32 17.5C32.4 16.6 32.4 15.4 32 14.5C31.6 13.6 30.5 12.3 29.5 12C28.5 11.7 26.9 12.1 26 12.5Z"
        );
        assert_eq!(
            a.paths[1].d,
            "M5.5 4C7.3 3.8 12.8 3.8 14.5 4C16.3 4.3 15.8 4.1 16 5.5C16.3 6.9 16.3 11.1 16 12.5C15.8 13.9 16.3 13.8 14.5 14C12.8 14.3 7.3 14.3 5.5 14C3.8 13.8 4.3 13.9 4 12.5C3.8 11.1 3.8 6.9 4 5.5C4.3 4.1 3.8 4.3 5.5 4Z"
        );

        let straight = TraceOptions {
            smooth: 0.0,
            scale: 2.0,
            min_area: 4.0,
            ..TraceOptions::default()
        };
        let b = trace_regions(&picture, 40, 30, &straight);
        assert_eq!(
            traced_svg(&b, 80.0, 60.0, "a<b", false, 2.0),
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"80\" height=\"60\" viewBox=\"0 0 80 60\"><g id=\"a&lt;b\"><path d=\"M51 14L61 14L65 16L74 27L74 37L72 41L61 50L51 50L47 48L38 37L38 27L40 23ZM52 25L48 29L48 35L53 40L59 40L64 35L64 29L59 24Z\" fill=\"#1e3cc8\" fill-rule=\"evenodd\"/><path d=\"M11 8L29 8L32 11L32 25L29 28L11 28L8 25L8 11Z\" fill=\"#dc1e28\" fill-rule=\"evenodd\"/></g></svg>"
        );
        assert_eq!((b.paths[0].area, b.paths[1].area), (1024.0, 464.0));

        let gradient = gradient_picture();
        let two = TraceOptions {
            colors: 2,
            min_area: 2.0,
            max_points: 40,
            ..TraceOptions::default()
        };
        let c = trace_regions(&gradient, 24, 16, &two);
        assert_eq!(c.background.as_deref(), Some("#615f30"));
        assert_eq!(c.palette, ["#615f30", "#8784b2"]);
        assert_eq!(
            (c.error, c.suggest, c.regions, c.dropped, c.tolerance),
            (98.4, Some(TraceSuggest::Photo), 24, 0, 0.7)
        );
        assert_eq!(c.paths.len(), 1);
        assert_eq!(
            (
                c.paths[0].color.as_str(),
                c.paths[0].area,
                c.paths[0].points
            ),
            ("#8784b2", 275.0, 11)
        );
        assert_eq!(
            c.paths[0].d,
            "M11.5 2C11.5 2 12.7 2.8 13.5 3C14.3 3.2 15.8 3.2 16.5 3C17.2 2.8 16.3 2.1 17.5 2C18.8 1.9 24 2.5 24 2.5C24 2.5 23.5 16 23.5 16C23.5 16 3 15.5 3 15.5C3 15.5 2 13.8 2 12.5C2 11.2 2.1 9.1 3 7.5C3.9 5.9 6.3 3.8 7.5 3C8.8 2.3 9.8 3.2 10.5 3C11.2 2.8 11.5 2 11.5 2Z"
        );

        // Five colors, no ground and a point cap: the tolerance is raised twice.
        let capped = TraceOptions {
            colors: 5,
            min_area: 1.0,
            max_points: 30,
            background: TraceBackground::None,
            ..TraceOptions::default()
        };
        let e = trace_regions(&gradient, 24, 16, &capped);
        assert_eq!(
            (e.background, e.error, e.regions, e.tolerance),
            (None, 71.5, 32, 1.57)
        );
        assert_eq!(
            e.palette,
            ["#432526", "#7192cf", "#b7a648", "#ad347e", "#30a54a"]
        );
        let got: Vec<_> = e
            .paths
            .iter()
            .map(|p| (p.color.as_str(), p.area, p.points, p.d.len()))
            .collect();
        assert_eq!(
            got,
            [
                ("#30a54a", 115.0, 9, 203),
                ("#ad347e", 97.0, 7, 156),
                ("#b7a648", 77.0, 4, 98),
                ("#432526", 63.0, 4, 87),
                ("#7192cf", 32.0, 4, 98),
            ]
        );
    }
}
