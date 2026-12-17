//! The outline of a subject as vector paths, for cut_out output "outline"
//! (`backend/cutout/outline.mjs`). Every `step`-th matte frame is made small (640 px on its long
//! side), the largest contour is traced by marching squares (the crossing placed by linear
//! interpolation, so a steady matte gives a steady line) and simplified by Douglas-Peucker with
//! the tolerance raised until it fits the point budget (240 by default), and the points become a
//! closed path in the layer's own pixels.

use std::collections::{HashMap, HashSet};

pub const OUTLINE_STEP: usize = 4;
pub const OUTLINE_POINTS: usize = 240;
pub const OUTLINE_SIDE: f64 = 640.0;
const LEVEL: f64 = 128.0;

/// For each cell, the pairs of its edges (0 top, 1 right, 2 bottom, 3 left) a line joins, indexed
/// by which corners are in (top-left 8, top-right 4, bottom-right 2, bottom-left 1).
const CELL_LINES: [&[(u8, u8)]; 16] = [
    &[],
    &[(3, 2)],
    &[(2, 1)],
    &[(3, 1)],
    &[(0, 1)],
    &[(0, 3), (1, 2)],
    &[(0, 2)],
    &[(0, 3)],
    &[(0, 3)],
    &[(0, 2)],
    &[(0, 1), (2, 3)],
    &[(0, 1)],
    &[(3, 1)],
    &[(2, 1)],
    &[(3, 2)],
    &[],
];

/// The size an outline is traced at: the matte's own, at most 640 px on its long side.
pub fn outline_size(width: usize, height: usize) -> (usize, usize) {
    let factor = (OUTLINE_SIDE / width.max(height) as f64).min(1.0);
    let side = |v: usize| ((v as f64 * factor).round() as usize).max(2);
    (side(width), side(height))
}

/// A one-byte-a-pixel matte made smaller by averaging the pixels each new pixel covers.
pub fn shrink(matte: &[u8], width: usize, height: usize, to_w: usize, to_h: usize) -> Vec<u8> {
    if to_w == width && to_h == height {
        return matte.to_vec();
    }
    let mut out = vec![0u8; to_w * to_h];
    for y in 0..to_h {
        let y0 = y * height / to_h;
        let y1 = ((y + 1) * height / to_h).max(y0 + 1).min(height);
        for x in 0..to_w {
            let x0 = x * width / to_w;
            let x1 = ((x + 1) * width / to_w).max(x0 + 1).min(width);
            let mut sum = 0u32;
            for row in y0..y1 {
                sum += matte[row * width + x0..row * width + x1]
                    .iter()
                    .map(|&v| u32::from(v))
                    .sum::<u32>();
            }
            let count = ((y1 - y0) * (x1 - x0)) as u32;
            out[y * to_w + x] = ((sum + count / 2) / count) as u8;
        }
    }
    out
}

/// The largest contour of a matte as [[x, y], ...] in matte pixels, or None when nothing is in
/// (`traceOutline`).
pub fn trace_outline(
    matte: &[u8],
    width: usize,
    height: usize,
    points: usize,
) -> Option<Vec<[f64; 2]>> {
    // One empty pixel all around, so every contour closes.
    let (w, h) = (width + 2, height + 2);
    let mut grid = vec![0f64; w * h];
    for y in 0..height {
        for x in 0..width {
            grid[(y + 1) * w + x + 1] = f64::from(matte[y * width + x]);
        }
    }
    // An edge is named by its first corner and direction: horizontal 2 * i, vertical 2 * i + 1.
    let edge_id = |x: usize, y: usize, side: u8| -> usize {
        match side {
            0 => 2 * (y * w + x),
            2 => 2 * ((y + 1) * w + x),
            3 => 2 * (y * w + x) + 1,
            _ => 2 * (y * w + x + 1) + 1,
        }
    };
    let mut links: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut order: Vec<usize> = Vec::new();
    let mut link = |a: usize, b: usize, order: &mut Vec<usize>| {
        for (p, q) in [(a, b), (b, a)] {
            links
                .entry(p)
                .or_insert_with(|| {
                    order.push(p);
                    Vec::new()
                })
                .push(q);
        }
    };
    for y in 0..h - 1 {
        for x in 0..w - 1 {
            let tl = grid[y * w + x] >= LEVEL;
            let tr = grid[y * w + x + 1] >= LEVEL;
            let br = grid[(y + 1) * w + x + 1] >= LEVEL;
            let bl = grid[(y + 1) * w + x] >= LEVEL;
            let code = (usize::from(tl) << 3)
                | (usize::from(tr) << 2)
                | (usize::from(br) << 1)
                | usize::from(bl);
            for &(from, to) in CELL_LINES[code] {
                link(edge_id(x, y, from), edge_id(x, y, to), &mut order);
            }
        }
    }
    if links.is_empty() {
        return None;
    }
    let at = |id: usize| -> [f64; 2] {
        let vertical = id % 2 == 1;
        let corner = id / 2;
        let (x, y) = (corner % w, corner / w);
        let a = grid[y * w + x];
        let b = if vertical {
            grid[(y + 1) * w + x]
        } else {
            grid[y * w + x + 1]
        };
        let t = if b == a {
            0.5
        } else {
            ((LEVEL - a) / (b - a)).clamp(0.0, 1.0)
        };
        if vertical {
            [x as f64 - 1.0, y as f64 - 1.0 + t]
        } else {
            [x as f64 - 1.0 + t, y as f64 - 1.0]
        }
    };
    // Walk each loop once; keep the one enclosing the most area.
    let mut seen: HashSet<usize> = HashSet::new();
    let mut best: Option<Vec<[f64; 2]>> = None;
    let mut best_area = 0.0;
    for &start in &order {
        if seen.contains(&start) {
            continue;
        }
        let mut lp: Vec<[f64; 2]> = Vec::new();
        let mut previous = usize::MAX;
        let mut current = start;
        while seen.insert(current) {
            lp.push(at(current));
            let next = links[&current]
                .iter()
                .copied()
                .find(|&id| id != previous && !seen.contains(&id));
            let Some(next) = next else { break };
            previous = current;
            current = next;
        }
        let n = lp.len();
        let twice: f64 = (0..n)
            .map(|i| {
                let ([x, y], [nx, ny]) = (lp[i], lp[(i + 1) % n]);
                x * ny - nx * y
            })
            .sum();
        let area = (twice / 2.0).abs();
        if n >= 3 && area > best_area {
            best_area = area;
            best = Some(lp);
        }
    }
    let best = best?;
    // Where the subject is cut by the frame, the loop's border run moves off the picture by a
    // margin, so a stroke there is out of sight (6% of the longer side).
    let margin = (0.06 * width.max(height) as f64).round().max(4.0);
    let off = |v: f64, last: f64| {
        if v < 0.0 {
            -margin
        } else if v > last {
            last + margin
        } else {
            v
        }
    };
    let moved: Vec<[f64; 2]> = best
        .iter()
        .map(|[x, y]| [off(*x, width as f64 - 1.0), off(*y, height as f64 - 1.0)])
        .collect();
    Some(simplify_loop(moved, points))
}

fn distance_to_segment(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let length = dx * dx + dy * dy;
    let t = if length == 0.0 {
        0.0
    } else {
        (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / length).clamp(0.0, 1.0)
    };
    (p[0] - (a[0] + t * dx)).hypot(p[1] - (a[1] + t * dy))
}

fn douglas_peucker(points: &[[f64; 2]], tolerance: f64) -> Vec<[f64; 2]> {
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    let mut stack = vec![(0, points.len() - 1)];
    while let Some((first, last)) = stack.pop() {
        let (mut far, mut farthest) = (None, tolerance);
        for (index, point) in points.iter().enumerate().take(last).skip(first + 1) {
            let distance = distance_to_segment(*point, points[first], points[last]);
            if distance > farthest {
                far = Some(index);
                farthest = distance;
            }
        }
        if let Some(far) = far {
            keep[far] = true;
            stack.push((first, far));
            stack.push((far, last));
        }
    }
    points
        .iter()
        .zip(keep)
        .filter_map(|(p, k)| k.then_some(*p))
        .collect()
}

/// A closed loop with at most `limit` points (`simplifyLoop`).
pub fn simplify_loop(lp: Vec<[f64; 2]>, limit: usize) -> Vec<[f64; 2]> {
    if lp.len() <= limit {
        return lp;
    }
    // Split at the point farthest from the first, so the closing edge is not a special case.
    let (mut split, mut farthest) = (1, 0.0);
    for (index, [x, y]) in lp.iter().enumerate() {
        let distance = (x - lp[0][0]).hypot(y - lp[0][1]);
        if distance > farthest {
            split = index;
            farthest = distance;
        }
    }
    let first: Vec<[f64; 2]> = lp[..=split].to_vec();
    let mut second: Vec<[f64; 2]> = lp[split..].to_vec();
    second.push(lp[0]);
    let mut tolerance = 0.25;
    let mut result = lp.clone();
    while tolerance < 200.0 {
        let a = douglas_peucker(&first, tolerance);
        let b = douglas_peucker(&second, tolerance);
        result = a[..a.len() - 1]
            .iter()
            .chain(&b[..b.len() - 1])
            .copied()
            .collect();
        if result.len() <= limit {
            break;
        }
        tolerance *= 1.3;
    }
    result
}

fn number(value: f64) -> String {
    let rounded = (value * 100.0).round() / 100.0;
    if rounded == 0.0 {
        "0".into()
    } else {
        format!("{rounded}")
    }
}

/// A closed polyline in the layer's pixels from matte-pixel points (`outlinePathData`).
pub fn outline_path_data(points: &[[f64; 2]], scale_x: f64, scale_y: f64) -> String {
    let parts: Vec<String> = points
        .iter()
        .map(|[x, y]| {
            format!(
                "{} {}",
                number((x + 0.5) * scale_x),
                number((y + 0.5) * scale_y)
            )
        })
        .collect();
    format!("M{} Z", parts.join(" L"))
}

/// The box of a points loop in shares of the picture, kept inside it (`pointsBox`).
pub fn points_box(points: &[[f64; 2]], width: usize, height: usize) -> [f64; 4] {
    let share = |v: f64, size: usize| ((v / size as f64).clamp(0.0, 1.0) * 1000.0).round() / 1000.0;
    let min = |i: usize| points.iter().map(|p| p[i]).fold(f64::INFINITY, f64::min);
    let max = |i: usize| {
        points
            .iter()
            .map(|p| p[i])
            .fold(f64::NEG_INFINITY, f64::max)
    };
    [
        share(min(0), width),
        share(min(1), height),
        share(max(0) + 1.0, width),
        share(max(1) + 1.0, height),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traces_the_largest_shape_as_a_closed_path() {
        // A 20x10 matte: a 6x4 block and a single pixel; the block is the outline.
        let (w, h) = (20, 10);
        let mut matte = vec![0u8; w * h];
        for y in 3..7 {
            for x in 4..10 {
                matte[y * w + x] = 255;
            }
        }
        matte[w + 16] = 255;
        let points = trace_outline(&matte, w, h, 240).expect("a shape");
        let b = points_box(&points, w, h);
        assert_eq!(b, [0.175, 0.25, 0.525, 0.75]);
        let path = outline_path_data(&points, 2.0, 2.0);
        assert!(path.starts_with('M') && path.ends_with(" Z"), "{path}");
        assert!(trace_outline(&[0u8; 200], w, h, 240).is_none());
        // Simplifying keeps a loop within its budget.
        let circle: Vec<[f64; 2]> = (0..400)
            .map(|i| {
                let a = f64::from(i) / 400.0 * std::f64::consts::TAU;
                [50.0 + 40.0 * a.cos(), 50.0 + 40.0 * a.sin()]
            })
            .collect();
        assert!(simplify_loop(circle, 24).len() <= 24);
    }
}
