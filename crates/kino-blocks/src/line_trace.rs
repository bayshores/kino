//! Line art traced from a picture: the engine part of `trace_image {lines:true}`, ported from
//! `engine/lineArt.js` (`draw.rs` has a simpler, different line art for drawn shapes). On a small
//! gray frame (and the cut-out's alpha as a matte, so only the subject is traced), the steps are
//! the Canny edge detector's, then thinning and chain following:
//!   1. a 3x3 binomial blur (sensor and JPEG noise),
//!   2. Sobel gradients,
//!   3. non-maximum suppression across the gradient (an edge one pixel wide),
//!   4. hysteresis: strong edges are the top share of the gradients inside the matte, weak ones
//!      count where they touch a strong one,
//!   5. Zhang-Suen thinning (the staircase pixels NMS leaves on diagonals),
//!   6. the one-pixel lines are followed into chains from their ends, split at junctions,
//!   7. each chain is simplified (Douglas-Peucker) to a short open stroke.
//!
//! The output is path data of open strokes ("M x y L x y ...") in the frame's pixels times `scale`.
//! A traced clip is kept in a side file (`kino-agent` `line_art.rs`): one path per drawing, at
//! source seconds `times`; `drawing_at` picks the one a clip shows at a moment.

/// The side file's format version (`LINE_ART_VERSION`).
pub const LINE_ART_VERSION: u64 = 1;
/// The gradient a strong edge needs at least (Sobel on 0..255 luma, up to about 1,440): a flat
/// frame's noise never traces (guess: compression noise measures under 20).
const MIN_STRONG: f64 = 28.0;
/// Matte pixels count from 50% alpha; edges are kept within this many pixels outside the matte,
/// so the subject's own silhouette is traced (its edge falls just outside a hard matte).
const MATTE_LEVEL: u8 = 128;
const MATTE_REACH: i64 = 2;

/// Tracing settings (`LINE_DEFAULTS`).
#[derive(Debug, Clone, Copy)]
pub struct LineOptions<'a> {
    /// One byte a pixel, the cut-out's alpha: edges are kept inside it.
    pub mask: Option<&'a [u8]>,
    /// 0..1: the share of edge candidates that count as strong is 8% + 32% x detail (at 0.5, a
    /// person on a plain wall traced as an outline and its main folds, no wall texture).
    pub detail: f64,
    /// Shorter chains (frame pixels) are specks.
    pub min_length: f64,
    /// Douglas-Peucker tolerance, frame pixels.
    pub tolerance: f64,
    /// Points kept per drawing, longest strokes first (a 480 px frame's drawing is about 12 KB).
    pub max_points: usize,
    /// Output units per frame pixel.
    pub scale: f64,
}

impl Default for LineOptions<'_> {
    fn default() -> Self {
        Self {
            mask: None,
            detail: 0.5,
            min_length: 8.0,
            tolerance: 0.8,
            max_points: 1200,
            scale: 1.0,
        }
    }
}

/// One traced drawing: its path data, how many strokes and points it kept.
#[derive(Debug, Clone, PartialEq)]
pub struct TracedLines {
    pub d: String,
    pub strokes: usize,
    pub points: usize,
}

fn blur(gray: &[u8], width: usize, height: usize) -> Vec<f32> {
    let mut tmp = vec![0f32; width * height];
    let mut out = vec![0f32; width * height];
    let at = |v: i64, max: usize| v.clamp(0, max as i64) as usize;
    for y in 0..height {
        let row = y * width;
        for x in 0..width {
            let left = f64::from(gray[row + at(x as i64 - 1, width - 1)]);
            let right = f64::from(gray[row + at(x as i64 + 1, width - 1)]);
            tmp[row + x] = ((left + 2.0 * f64::from(gray[row + x]) + right) / 4.0) as f32;
        }
    }
    for y in 0..height {
        let up = at(y as i64 - 1, height - 1) * width;
        let down = at(y as i64 + 1, height - 1) * width;
        for x in 0..width {
            let sum = f64::from(tmp[up + x])
                + 2.0 * f64::from(tmp[y * width + x])
                + f64::from(tmp[down + x]);
            out[y * width + x] = (sum / 4.0) as f32;
        }
    }
    out
}

/// Pixels inside the matte (or near it), as 1/0; every pixel without a matte.
fn matte_zone(mask: Option<&[u8]>, width: usize, height: usize) -> Vec<u8> {
    let Some(mask) = mask.filter(|m| m.len() >= width * height) else {
        return vec![1; width * height];
    };
    let mut rows = vec![0u8; width * height];
    for y in 0..height {
        for x in 0..width {
            let hit = (-MATTE_REACH..=MATTE_REACH).any(|dx| {
                let nx = x as i64 + dx;
                nx >= 0 && (nx as usize) < width && mask[y * width + nx as usize] >= MATTE_LEVEL
            });
            rows[y * width + x] = u8::from(hit);
        }
    }
    let mut zone = vec![0u8; width * height];
    for y in 0..height {
        for x in 0..width {
            let hit = (-MATTE_REACH..=MATTE_REACH).any(|dy| {
                let ny = y as i64 + dy;
                ny >= 0 && (ny as usize) < height && rows[ny as usize * width + x] == 1
            });
            zone[y * width + x] = u8::from(hit);
        }
    }
    zone
}

/// One-pixel edges (1) of a gray frame inside the matte: Canny with automatic thresholds.
pub fn edge_map(
    gray: &[u8],
    width: usize,
    height: usize,
    mask: Option<&[u8]>,
    detail: f64,
) -> Vec<u8> {
    let size = width * height;
    let mut edges = vec![0u8; size];
    if width < 3 || height < 3 || gray.len() < size {
        return edges;
    }
    let smooth = blur(gray, width, height);
    let zone = matte_zone(mask, width, height);
    let mut magnitude = vec![0f32; size];
    let mut direction = vec![0u8; size];
    for y in 1..height - 1 {
        for x in 1..width - 1 {
            let p = y * width + x;
            if zone[p] == 0 {
                continue;
            }
            let v = |i: usize| f64::from(smooth[i]);
            let (a, b, c) = (v(p - width - 1), v(p - width), v(p - width + 1));
            let (d, f) = (v(p - 1), v(p + 1));
            let (g, h, i) = (v(p + width - 1), v(p + width), v(p + width + 1));
            let gx = c + 2.0 * f + i - a - 2.0 * d - g;
            let gy = g + 2.0 * h + i - a - 2.0 * b - c;
            magnitude[p] = gx.hypot(gy) as f32;
            // 0: horizontal gradient (a vertical edge), 1: 45 degrees, 2: vertical, 3: 135 degrees.
            let angle = gy.atan2(gx).to_degrees();
            let folded = if angle < 0.0 { angle + 180.0 } else { angle };
            direction[p] = if !(22.5..157.5).contains(&folded) {
                0
            } else if folded < 67.5 {
                1
            } else if folded < 112.5 {
                2
            } else {
                3
            };
        }
    }
    let steps: [(i64, i64); 4] = [(1, 0), (1, 1), (0, 1), (-1, 1)];
    let mut thin = vec![0f32; size];
    let mut candidates = Vec::new();
    for y in 1..height - 1 {
        for x in 1..width - 1 {
            let p = y * width + x;
            let m = magnitude[p];
            if m <= 0.0 {
                continue;
            }
            let (sx, sy) = steps[direction[p] as usize];
            let q = sy * width as i64 + sx;
            let ahead = magnitude[(p as i64 + q) as usize];
            let behind = magnitude[(p as i64 - q) as usize];
            if m >= ahead && m > behind {
                thin[p] = m;
                candidates.push(m);
            }
        }
    }
    if candidates.is_empty() {
        return edges;
    }
    candidates.sort_by(|a, b| b.total_cmp(a));
    let share = 0.08 + 0.32 * detail.clamp(0.0, 1.0);
    let pick = ((candidates.len() as f64 * share).floor() as usize).min(candidates.len() - 1);
    let high = MIN_STRONG.max(f64::from(candidates[pick]));
    let low = high * 0.4;
    // Hysteresis: a flood from every strong pixel through weak ones (8 neighbors).
    let mut stack = Vec::new();
    for p in 0..size {
        if f64::from(thin[p]) < high || edges[p] == 1 {
            continue;
        }
        edges[p] = 1;
        stack.push(p);
        while let Some(at) = stack.pop() {
            let x = (at % width) as i64;
            for dy in -1i64..=1 {
                for dx in -1i64..=1 {
                    let nx = x + dx;
                    let n = at as i64 + dy * width as i64 + dx;
                    if (dx != 0 || dy != 0)
                        && nx >= 0
                        && nx < width as i64
                        && n >= 0
                        && n < size as i64
                        && edges[n as usize] == 0
                        && f64::from(thin[n as usize]) >= low
                    {
                        edges[n as usize] = 1;
                        stack.push(n as usize);
                    }
                }
            }
        }
    }
    thin_edges(&mut edges, width, height);
    edges
}

/// Zhang-Suen thinning of a 1/0 map, in place: lines one pixel wide that keep their connections.
pub fn thin_edges(map: &mut [u8], width: usize, height: usize) {
    if width < 3 || height < 3 {
        return;
    }
    let mut remove = Vec::new();
    let mut changed = true;
    let mut pass = 0;
    while changed && pass < 40 {
        changed = false;
        pass += 1;
        for step in 0..2 {
            remove.clear();
            for y in 1..height - 1 {
                for x in 1..width - 1 {
                    let p = y * width + x;
                    if map[p] == 0 {
                        continue;
                    }
                    // Neighbors clockwise from the top: P2..P9.
                    let n = [
                        map[p - width],
                        map[p - width + 1],
                        map[p + 1],
                        map[p + width + 1],
                        map[p + width],
                        map[p + width - 1],
                        map[p - 1],
                        map[p - width - 1],
                    ];
                    let count: u8 = n.iter().sum();
                    if !(2..=6).contains(&count) {
                        continue;
                    }
                    let turns = (0..8).filter(|&k| n[k] == 0 && n[(k + 1) % 8] == 1).count();
                    if turns != 1 {
                        continue;
                    }
                    let blocked = if step == 0 {
                        n[0] * n[2] * n[4] != 0 || n[2] * n[4] * n[6] != 0
                    } else {
                        n[0] * n[2] * n[6] != 0 || n[0] * n[4] * n[6] != 0
                    };
                    if blocked {
                        continue;
                    }
                    remove.push(p);
                }
            }
            for &p in &remove {
                map[p] = 0;
            }
            if !remove.is_empty() {
                changed = true;
            }
        }
    }
}

/// The 8 neighbors of a pixel, 4-neighbors first (a chain follows the straight step before the
/// diagonal one, so it does not cut a corner and leave the corner pixel as a speck).
const ORDER: [(i64, i64); 8] = [
    (0, -1),
    (1, 0),
    (0, 1),
    (-1, 0),
    (1, -1),
    (1, 1),
    (-1, 1),
    (-1, -1),
];

/// The one-pixel lines of a 1/0 map as chains of (x, y) pixel centers, split at junctions.
pub fn edge_chains(map: &[u8], width: usize, height: usize) -> Vec<Vec<(f64, f64)>> {
    let neighbors = |p: usize| -> Vec<usize> {
        let (x, y) = ((p % width) as i64, (p / width) as i64);
        ORDER
            .iter()
            .filter_map(|&(dx, dy)| {
                let (nx, ny) = (x + dx, y + dy);
                let inside = nx >= 0 && nx < width as i64 && ny >= 0 && ny < height as i64;
                let n = (ny * width as i64 + nx) as usize;
                (inside && map[n] != 0).then_some(n)
            })
            .collect()
    };
    let size = width * height;
    let mut degree = vec![0u8; size];
    for p in 0..size {
        if map[p] != 0 {
            degree[p] = neighbors(p).len() as u8;
        }
    }
    let mut used = vec![0u8; size];
    let mut chains: Vec<Vec<usize>> = Vec::new();
    let walk = |start: usize, first: Option<usize>, used: &mut Vec<u8>| -> Vec<usize> {
        let mut chain = vec![start];
        if degree[start] < 3 {
            used[start] = 1;
        }
        let mut at = first;
        while let Some(here) = at {
            if used[here] != 0 {
                break;
            }
            chain.push(here);
            if degree[here] >= 3 {
                break; // a junction ends the chain (and stays free for the others)
            }
            used[here] = 1;
            at = neighbors(here)
                .into_iter()
                .find(|&n| used[n] == 0 && n != start);
        }
        chain
    };
    // From line ends, then from junctions out along each free branch, then closed loops.
    for p in 0..size {
        if map[p] != 0 && degree[p] == 1 && used[p] == 0 {
            let first = neighbors(p).first().copied();
            chains.push(walk(p, first, &mut used));
        }
    }
    for p in 0..size {
        if map[p] != 0 && degree[p] >= 3 {
            for n in neighbors(p) {
                if used[n] == 0 && degree[n] < 3 {
                    chains.push(walk(p, Some(n), &mut used));
                }
            }
        }
    }
    for p in 0..size {
        if map[p] != 0 && used[p] == 0 && degree[p] < 3 {
            let next = neighbors(p).into_iter().find(|&n| used[n] == 0);
            let mut chain = match next {
                None => vec![p],
                Some(n) => walk(p, Some(n), &mut used),
            };
            used[p] = 1;
            // A closed loop ends where it began.
            if chain.len() > 2
                && chain
                    .last()
                    .is_some_and(|&last| neighbors(last).contains(&p))
            {
                chain.push(p);
            }
            chains.push(chain);
        }
    }
    chains
        .into_iter()
        .map(|chain| {
            chain
                .into_iter()
                .map(|p| ((p % width) as f64 + 0.5, (p / width) as f64 + 0.5))
                .collect()
        })
        .collect()
}

fn distance_to_segment(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    let t = if length > 0.0 {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / length).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p.0 - a.0 - t * dx).hypot(p.1 - a.1 - t * dy)
}

/// Douglas-Peucker on an open polyline: the points kept within `tolerance` (traceImage.js).
fn simplify_open(points: &[(f64, f64)], tolerance: f64) -> Vec<(f64, f64)> {
    if points.len() < 3 {
        return points.to_vec();
    }
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    let mut stack = vec![(0usize, points.len() - 1)];
    while let Some((a, b)) = stack.pop() {
        let (mut far, mut most) = (None, tolerance);
        for (i, point) in points.iter().enumerate().take(b).skip(a + 1) {
            let d = distance_to_segment(*point, points[a], points[b]);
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
        .filter_map(|(p, k)| k.then_some(*p))
        .collect()
}

fn round1(value: f64) -> f64 {
    (value * 10.0 + 0.5).floor() / 10.0
}

/// The line art of a gray frame (one byte a pixel, `width` x `height`): open strokes as path data.
pub fn trace_lines(gray: &[u8], width: usize, height: usize, options: &LineOptions) -> TracedLines {
    let map = edge_map(gray, width, height, options.mask, options.detail);
    let chains = edge_chains(&map, width, height);
    let mut kept: Vec<(f64, &Vec<(f64, f64)>)> = chains
        .iter()
        .map(|chain| {
            let length = chain
                .windows(2)
                .map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1))
                .sum::<f64>();
            (length, chain)
        })
        .filter(|(length, _)| *length >= options.min_length)
        .collect();
    // Longest first; a stable sort keeps the found order between equals.
    kept.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut d = String::new();
    let (mut strokes, mut points) = (0, 0);
    for (_, chain) in kept {
        let simple = simplify_open(chain, options.tolerance);
        if points + simple.len() > options.max_points {
            continue;
        }
        points += simple.len();
        strokes += 1;
        for (i, (x, y)) in simple.iter().enumerate() {
            d.push(if i == 0 { 'M' } else { 'L' });
            let (x, y) = (round1(x * options.scale), round1(y * options.scale));
            d.push_str(&format!("{x} {y}"));
        }
    }
    TracedLines { d, strokes, points }
}

/// The drawing shown at `source_time` seconds of a traced file: the index of the last one at or
/// before it (the first before the first). `None` for a file with no drawings.
pub fn drawing_at(times: &[f64], source_time: f64) -> Option<usize> {
    if times.is_empty() {
        return None;
    }
    if source_time.is_nan() || source_time < times[0] {
        return Some(0);
    }
    let (mut low, mut high) = (0usize, times.len() - 1);
    while low < high {
        let middle = (low + high).div_ceil(2);
        if times[middle] <= source_time + 1e-4 {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    Some(low)
}

#[cfg(test)]
mod tests {
    use super::*;

    // A 64x40 gray frame: a light rectangle (x 16..48, y 10..30) on a dark ground.
    fn frame() -> Vec<u8> {
        let mut gray = vec![30u8; 64 * 40];
        for y in 10..30 {
            for x in 16..48 {
                gray[y * 64 + x] = 220;
            }
        }
        gray
    }

    fn strokes_of(d: &str) -> Vec<Vec<(f64, f64)>> {
        d.split('M')
            .filter(|s| !s.is_empty())
            .map(|stroke| {
                stroke
                    .split('L')
                    .map(|pair| {
                        let mut it = pair.split(' ').map(|v| v.parse::<f64>().expect("number"));
                        (it.next().expect("x"), it.next().expect("y"))
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn a_shapes_edges_become_one_line_strokes_along_its_border() {
        let traced = trace_lines(&frame(), 64, 40, &LineOptions::default());
        let strokes = strokes_of(&traced.d);
        assert!((1..=4).contains(&strokes.len()), "{}", traced.d);
        let border = |(x, y): (f64, f64)| {
            (x - 16.0)
                .abs()
                .min((x - 48.0).abs())
                .min((y - 10.0).abs())
                .min((y - 30.0).abs())
        };
        assert!(strokes.iter().flatten().all(|&p| border(p) <= 1.5));
        let length: f64 = strokes
            .iter()
            .map(|s| {
                s.windows(2)
                    .map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1))
                    .sum::<f64>()
            })
            .sum();
        assert!(
            length > 80.0 && length < 112.0,
            "one line, not two: {length}"
        );
        assert!(traced.points < 20, "{}", traced.points);
        let mut mask = vec![0u8; 64 * 40];
        for y in 0..40 {
            for x in 0..30 {
                mask[y * 64 + x] = 255;
            }
        }
        let masked = LineOptions {
            mask: Some(&mask),
            ..LineOptions::default()
        };
        let inside = trace_lines(&frame(), 64, 40, &masked);
        assert!(
            strokes_of(&inside.d)
                .iter()
                .flatten()
                .all(|&(x, _)| x <= 33.0)
        );
        let flat = trace_lines(&[90u8; 64 * 40], 64, 40, &LineOptions::default());
        assert_eq!(flat.d, "");
    }

    #[test]
    fn a_traced_clip_holds_each_drawing_until_the_next() {
        let times = [0.0, 2.0 / 24.0, 4.0 / 24.0];
        assert_eq!(drawing_at(&times, 1.0 / 24.0), Some(0));
        assert_eq!(drawing_at(&times, 2.0 / 24.0), Some(1));
        assert_eq!(drawing_at(&times, 9.0), Some(2));
        assert_eq!(drawing_at(&times, -1.0), Some(0));
        assert_eq!(drawing_at(&[], 1.0), None);
    }
}
