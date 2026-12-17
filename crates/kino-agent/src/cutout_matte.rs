//! The matte clean-up a cut_out shares (`backend/cutout/matte.mjs`): holes filled, the edge
//! refined against the picture's luma (a guided filter), a temporal median over five frames, then
//! the agent's grow, feather and open edges. A matte is one byte a pixel, 255 inside the subject.

/// A matte value at or above this is subject.
const HALF: u8 = 128;
/// Holes up to this share of the picture inside the subject are filled (`HOLE_SHARE`).
pub const HOLE_SHARE: f64 = 0.01;
/// The guided filter's radius in pixels: about one stair step of Vision's upscaled mask at 1080p.
pub const REFINE_RADIUS: f64 = 8.0;
const REFINE_EPS: f64 = 0.004;
const REFINE_CONTRAST: f64 = 2.0;
/// The border fade or carry for open edges, as a share of the short side (`DEFAULT_OPEN_EDGES`).
pub const DEFAULT_OPEN_EDGES: f64 = 0.03;
/// edge "crisp": the soft band is steepened this many times around half (`CRISP_CONTRAST`).
const CRISP_CONTRAST: f64 = 4.0;
/// A frame with fewer subject pixels than this share of the picture is empty (`EMPTY_SHARE`).
pub const EMPTY_SHARE: f64 = 0.0005;
/// A matte value at or above SEEN is part of the subject; at or above FIRM it is solid.
const SEEN: u8 = 32;
const FIRM: u8 = 224;
const INFINITE: f64 = 1e20;

/// Luma of a BGRA picture (the guide for refine_edges).
pub fn luma_from_bgra(bgra: &[u8]) -> Vec<u8> {
    bgra.as_chunks::<4>()
        .0
        .iter()
        .map(|p| ((29 * u32::from(p[0]) + 150 * u32::from(p[1]) + 77 * u32::from(p[2])) >> 8) as u8)
        .collect()
}

/// The subject's bounding box: (left, top, right, bottom) of nonzero pixels, or None.
fn nonzero_box(matte: &[u8], width: usize, height: usize) -> Option<(usize, usize, usize, usize)> {
    let (mut left, mut right, mut top, mut bottom) = (width, 0, height, 0);
    let mut any = false;
    for y in 0..height {
        let row = &matte[y * width..(y + 1) * width];
        let Some(first) = row.iter().position(|v| *v != 0) else {
            continue;
        };
        let last = row.iter().rposition(|v| *v != 0).unwrap_or(first);
        left = left.min(first);
        right = right.max(last);
        top = top.min(y);
        bottom = y;
        any = true;
    }
    any.then_some((left, top, right, bottom))
}

/// Background pieces inside the subject (not touching the border) up to `share` of the picture
/// become subject.
pub fn fill_holes(matte: &[u8], width: usize, height: usize, share: f64) -> Vec<u8> {
    let mut out = matte.to_vec();
    let limit = share * (width * height) as f64;
    let mut seen = vec![false; matte.len()];
    let mut queue: Vec<usize> = Vec::new();
    for start in 0..matte.len() {
        if seen[start] || matte[start] >= HALF {
            continue;
        }
        queue.clear();
        queue.push(start);
        seen[start] = true;
        let mut head = 0;
        let mut border = false;
        while head < queue.len() {
            let i = queue[head];
            head += 1;
            let (x, y) = (i % width, i / width);
            if x == 0 || y == 0 || x == width - 1 || y == height - 1 {
                border = true;
            }
            let mut visit = |j: usize, queue: &mut Vec<usize>| {
                if !seen[j] && matte[j] < HALF {
                    seen[j] = true;
                    queue.push(j);
                }
            };
            if x > 0 {
                visit(i - 1, &mut queue);
            }
            if x + 1 < width {
                visit(i + 1, &mut queue);
            }
            if y > 0 {
                visit(i - width, &mut queue);
            }
            if y + 1 < height {
                visit(i + width, &mut queue);
            }
        }
        if !border && (queue.len() as f64) <= limit {
            for &k in &queue {
                out[k] = 255;
            }
        }
    }
    out
}

/// One box blur of radius r along rows (the row's ends repeat outwards).
fn box_rows(src: &[f32], dst: &mut [f32], width: usize, height: usize, r: usize) {
    let span = (2 * r + 1) as f32;
    let last = width as isize - 1;
    let clamp = |k: isize| k.clamp(0, last) as usize;
    for y in 0..height {
        let row = &src[y * width..(y + 1) * width];
        let mut sum: f32 = (-(r as isize)..=r as isize).map(|k| row[clamp(k)]).sum();
        for x in 0..width {
            dst[y * width + x] = sum / span;
            sum += row[clamp(x as isize + r as isize + 1)] - row[clamp(x as isize - r as isize)];
        }
    }
}

/// One box blur of radius r along columns, row by row with a running sum per column.
fn box_columns(src: &[f32], dst: &mut [f32], width: usize, height: usize, r: usize) {
    let span = (2 * r + 1) as f64;
    let last = height as isize - 1;
    let clamp = |k: isize| k.clamp(0, last) as usize;
    let mut sums = vec![0f64; width];
    for k in -(r as isize)..=r as isize {
        let row = clamp(k) * width;
        for x in 0..width {
            sums[x] += f64::from(src[row + x]);
        }
    }
    for y in 0..height {
        let add = clamp(y as isize + r as isize + 1) * width;
        let remove = clamp(y as isize - r as isize) * width;
        for x in 0..width {
            dst[y * width + x] = (sums[x] / span) as f32;
            sums[x] += f64::from(src[add + x]) - f64::from(src[remove + x]);
        }
    }
}

fn box_blur(a: &mut [f32], tmp: &mut [f32], width: usize, height: usize, r: usize) {
    box_rows(a, tmp, width, height, r);
    box_columns(tmp, a, width, height, r);
}

/// A guided filter of the matte against the picture's luma, then a contrast curve around half,
/// on the subject's box with room (`refineEdges`).
pub fn refine_edges(
    matte: &[u8],
    guide: &[u8],
    width: usize,
    height: usize,
    radius: f64,
) -> Vec<u8> {
    let Some((left, top, right, bottom)) = nonzero_box(matte, width, height) else {
        return matte.to_vec();
    };
    if radius <= 0.0 {
        return matte.to_vec();
    }
    let r = radius.round().max(1.0) as usize;
    let room = 2 * r + 2;
    let (left, top) = (left.saturating_sub(room), top.saturating_sub(room));
    let (right, bottom) = (
        (right + room).min(width - 1),
        (bottom + room).min(height - 1),
    );
    let (w, h) = (right - left + 1, bottom - top + 1);
    let n = w * h;
    let (mut i_mean, mut p_mean, mut ii, mut ip) =
        (vec![0f32; n], vec![0f32; n], vec![0f32; n], vec![0f32; n]);
    for y in 0..h {
        for x in 0..w {
            let from = (top + y) * width + left + x;
            let at = y * w + x;
            let i = f32::from(guide[from]) / 255.0;
            let p = f32::from(matte[from]) / 255.0;
            i_mean[at] = i;
            p_mean[at] = p;
            ii[at] = i * i;
            ip[at] = i * p;
        }
    }
    let mut tmp = vec![0f32; n];
    for a in [&mut i_mean, &mut p_mean, &mut ii, &mut ip] {
        box_blur(a, &mut tmp, w, h, r);
    }
    for k in 0..n {
        let variance = ii[k] - i_mean[k] * i_mean[k];
        let covariance = ip[k] - i_mean[k] * p_mean[k];
        let a = covariance / (variance + REFINE_EPS as f32);
        ii[k] = a;
        ip[k] = p_mean[k] - a * i_mean[k];
    }
    box_blur(&mut ii, &mut tmp, w, h, r);
    box_blur(&mut ip, &mut tmp, w, h, r);
    let mut out = matte.to_vec();
    for y in 0..h {
        for x in 0..w {
            let at = y * w + x;
            let to = (top + y) * width + left + x;
            let q = f64::from(ii[at]) * (f64::from(guide[to]) / 255.0) + f64::from(ip[at]);
            let v = (q - 0.5) * REFINE_CONTRAST + 0.5;
            out[to] = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    out
}

/// Holes filled, then the edge refined (`cleanMatte`).
pub fn clean_matte(
    matte: &[u8],
    guide: &[u8],
    width: usize,
    height: usize,
    refine: f64,
    holes: f64,
) -> Vec<u8> {
    let filled = if holes > 0.0 {
        fill_holes(matte, width, height, holes)
    } else {
        matte.to_vec()
    };
    if refine > 0.0 {
        refine_edges(&filled, guide, width, height, refine)
    } else {
        filled
    }
}

/// edge "auto": a clip is drawn when its drawings are held over frames (animation on 2s or 3s
/// repeats each picture), so frames that repeat the one before sit between frames that move. Over
/// the first 48 frames at 96x54 gray, drawn clips held 0.22 to 0.50 of their steps and camera
/// footage, a frozen shot and a screen recording 0 to 0.02 (the original's study, `DRAWN_HELD`).
pub const DRAWN_HELD: f64 = 0.3;
/// A step "repeats" under HELD_STEP mean luma change and "moves" over MOVE_STEP.
const HELD_STEP: f64 = 0.35;
const MOVE_STEP: f64 = 1.0;

/// The share of frame steps that hold a drawing between moves (`heldShare`): `frames` is
/// consecutive gray frames of `size` pixels each, back to back. A still clip scores 0.
pub fn held_share(frames: &[u8], size: usize) -> f64 {
    let count = frames.len() / size.max(1);
    let steps: Vec<f64> = (1..count)
        .map(|f| {
            let (a, b) = (
                &frames[f * size..][..size],
                &frames[(f - 1) * size..][..size],
            );
            let sum: u64 = a
                .iter()
                .zip(b)
                .map(|(x, y)| u64::from(x.abs_diff(*y)))
                .sum();
            sum as f64 / size as f64
        })
        .collect();
    if steps.is_empty() {
        return 0.0;
    }
    let moves = |i: Option<usize>| i.and_then(|i| steps.get(i)).is_some_and(|d| *d > MOVE_STEP);
    let held = (0..steps.len())
        .filter(|&i| steps[i] < HELD_STEP && (moves(i.checked_sub(1)) || moves(Some(i + 1))))
        .count();
    held as f64 / steps.len() as f64
}

/// Steepens the edge ramp around half (edge "crisp").
pub fn crispen(matte: &mut [u8]) {
    for v in matte.iter_mut() {
        *v = ((f64::from(*v) - 127.5) * CRISP_CONTRAST + 127.5)
            .round()
            .clamp(0.0, 255.0) as u8;
    }
}

// One-dimensional squared distance transform (Felzenszwalb and Huttenlocher).
fn distance_1d(f: &[f64], n: usize, d: &mut [f64], v: &mut [usize], z: &mut [f64]) {
    let mut k = 0usize;
    v[0] = 0;
    z[0] = -INFINITE;
    z[1] = INFINITE;
    for q in 1..n {
        let qf = q as f64;
        let mut s;
        loop {
            let vk = v[k] as f64;
            s = ((f[q] + qf * qf) - (f[v[k]] + vk * vk)) / (2.0 * qf - 2.0 * vk);
            if s <= z[k] && k > 0 {
                k -= 1;
            } else {
                break;
            }
        }
        if s <= z[k] {
            // k is 0 and the parabola at q is lower everywhere: it replaces the first one.
            v[0] = q;
            z[0] = -INFINITE;
            z[1] = INFINITE;
            continue;
        }
        k += 1;
        v[k] = q;
        z[k] = s;
        z[k + 1] = INFINITE;
    }
    k = 0;
    for (q, out) in d.iter_mut().enumerate().take(n) {
        while z[k + 1] < q as f64 {
            k += 1;
        }
        let dq = q as f64 - v[k] as f64;
        *out = dq * dq + f[v[k]];
    }
}

/// Squared distance to the nearest seed, exact within `limit` pixels.
fn squared_distance(seeds: &[bool], width: usize, height: usize, limit: f64) -> Vec<f64> {
    let mut grid = vec![INFINITE; width * height];
    let n = width.max(height);
    let (mut f, mut d, mut z) = (vec![0f64; n], vec![0f64; n], vec![0f64; n + 1]);
    let mut v = vec![0usize; n];
    for x in 0..width {
        if !(0..height).any(|y| seeds[y * width + x]) {
            continue;
        }
        for y in 0..height {
            f[y] = if seeds[y * width + x] { 0.0 } else { INFINITE };
        }
        distance_1d(&f, height, &mut d, &mut v, &mut z);
        for y in 0..height {
            grid[y * width + x] = d[y];
        }
    }
    let far = (limit + 1.0) * (limit + 1.0);
    for y in 0..height {
        let row = y * width;
        if !grid[row..row + width].iter().any(|g| *g <= far) {
            continue;
        }
        f[..width].copy_from_slice(&grid[row..row + width]);
        distance_1d(&f, width, &mut d, &mut v, &mut z);
        grid[row..row + width].copy_from_slice(&d[..width]);
    }
    grid
}

/// Moves the edge by `pixels` (positive grows), with a one-pixel anti-aliased edge (`grow`).
pub fn grow(matte: &[u8], width: usize, height: usize, pixels: f64) -> Vec<u8> {
    if pixels == 0.0 {
        return matte.to_vec();
    }
    let growing = pixels > 0.0;
    let seeds: Vec<bool> = matte.iter().map(|v| (*v >= HALF) == growing).collect();
    let distance = squared_distance(&seeds, width, height, pixels.abs() + 1.0);
    seeds
        .iter()
        .zip(&distance)
        .map(|(seed, dist)| {
            if *seed {
                return if growing { 255 } else { 0 };
            }
            let d = dist.sqrt();
            let coverage = if growing {
                1.0 + pixels - d
            } else {
                pixels + d
            };
            (coverage.clamp(0.0, 1.0) * 255.0).round() as u8
        })
        .collect()
}

/// Softens the edge over about `pixels` (three box blurs, sigma = pixels / 2.56) (`feather`).
pub fn feather(matte: &[u8], width: usize, height: usize, pixels: f64) -> Vec<u8> {
    if pixels <= 0.0 {
        return matte.to_vec();
    }
    let sigma = pixels / 2.56;
    let ideal = (12.0 * sigma * sigma / 3.0 + 1.0).sqrt();
    let mut lower = ideal.floor() as i64;
    if lower % 2 == 0 {
        lower -= 1;
    }
    let upper = lower + 2;
    let lf = lower as f64;
    let m = ((12.0 * sigma * sigma - 3.0 * lf * lf - 12.0 * lf - 9.0) / (-4.0 * lf - 4.0)).round()
        as i64;
    let mut a: Vec<f32> = matte.iter().map(|v| f32::from(*v)).collect();
    let mut tmp = vec![0f32; a.len()];
    for pass in 0..3 {
        let size = if pass < m { lower } else { upper };
        let r = (size - 1) / 2;
        if r > 0 {
            box_blur(&mut a, &mut tmp, width, height, r as usize);
        }
    }
    a.iter()
        .map(|v| v.round().clamp(0.0, 255.0) as u8)
        .collect()
}

/// grow and feather on the subject's box with room (`finishBox`).
fn finish_box(matte: &[u8], width: usize, height: usize, grow_by: f64, feather_by: f64) -> Vec<u8> {
    let Some((left, top, right, bottom)) = nonzero_box(matte, width, height) else {
        return vec![0; matte.len()];
    };
    let room =
        grow_by.max(0.0).ceil() as usize + 2 + (1.5 * feather_by.max(0.0)).ceil() as usize + 3;
    let (left, top) = (left.saturating_sub(room), top.saturating_sub(room));
    let (right, bottom) = (
        (right + room).min(width - 1),
        (bottom + room).min(height - 1),
    );
    let (w, h) = (right - left + 1, bottom - top + 1);
    let mut part = Vec::with_capacity(w * h);
    for y in 0..h {
        let from = (top + y) * width + left;
        part.extend_from_slice(&matte[from..from + w]);
    }
    if grow_by != 0.0 {
        part = grow(&part, w, h, grow_by);
    }
    if feather_by > 0.0 {
        part = feather(&part, w, h, feather_by);
    }
    let mut out = vec![0; matte.len()];
    for y in 0..h {
        let to = (top + y) * width + left;
        out[to..to + w].copy_from_slice(&part[y * w..(y + 1) * w]);
    }
    out
}

/// Fades the matte to 0 toward the borders over `pixels` (smoothstep), after `start` cleared pixels.
fn fade_open_edges(matte: &mut [u8], width: usize, height: usize, pixels: f64, start: f64) {
    if pixels <= 0.0 {
        return;
    }
    let ramp: Vec<f64> = (0..=(pixels + start).ceil() as usize)
        .map(|d| {
            let t = ((d as f64 + 0.5 - start) / pixels).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        })
        .collect();
    let reach = ramp.len() - 1;
    for y in 0..height {
        let dy = y.min(height - 1 - y);
        for x in 0..width {
            let d = dy.min(x).min(width - 1 - x);
            if d < reach {
                let i = y * width + x;
                matte[i] = (f64::from(matte[i]) * ramp[d]).round() as u8;
            }
        }
    }
}

/// Carries a subject cut by the frame out to the borders (`extendOpenEdges`).
fn extend_open_edges(matte: &[u8], width: usize, height: usize, pixels: f64) -> Vec<u8> {
    let mut out = matte.to_vec();
    let reach = (pixels.floor() as usize).min((width.min(height).saturating_sub(1)) / 2);
    if reach == 0 {
        return out;
    }
    let near = ((pixels / 4.0).round().max(1.0) as usize).min(reach);
    let carried = |inside: usize, close: usize| matte[inside].min(matte[close].saturating_mul(2));
    for d in 0..reach {
        let (top, bottom) = (d * width, (height - 1 - d) * width);
        let (top_in, bottom_in) = (reach * width, (height - 1 - reach) * width);
        let (top_near, bottom_near) = (near * width, (height - 1 - near) * width);
        for x in 0..width {
            let from_top = carried(top_in + x, top_near + x);
            let from_bottom = carried(bottom_in + x, bottom_near + x);
            out[top + x] = out[top + x].max(from_top);
            out[bottom + x] = out[bottom + x].max(from_bottom);
        }
        for y in 0..height {
            let row = y * width;
            let from_left = carried(row + reach, row + near);
            let from_right = carried(row + width - 1 - reach, row + width - 1 - near);
            out[row + d] = out[row + d].max(from_left);
            out[row + width - 1 - d] = out[row + width - 1 - d].max(from_right);
        }
    }
    out
}

/// grow, feather and open edges (`finishMatte`): `open_edges` above 0 fades toward the borders,
/// below 0 carries the subject out to them.
pub fn finish_matte(
    matte: &[u8],
    width: usize,
    height: usize,
    grow_by: f64,
    feather_by: f64,
    open_edges: f64,
) -> Vec<u8> {
    let shaped = grow_by != 0.0 || feather_by > 0.0;
    if open_edges < 0.0 {
        let base = if shaped {
            finish_box(matte, width, height, grow_by, feather_by)
        } else {
            matte.to_vec()
        };
        return extend_open_edges(&base, width, height, -open_edges);
    }
    let mut out = if shaped {
        finish_box(matte, width, height, grow_by, feather_by)
    } else {
        matte.to_vec()
    };
    let start = if shaped {
        grow_by.max(0.0) + feather_by.max(0.0)
    } else {
        0.0
    };
    fade_open_edges(&mut out, width, height, open_edges, start);
    out
}

/// Whether a matte has (almost) no subject.
pub fn is_empty(matte: &[u8]) -> bool {
    let on = matte.iter().filter(|v| **v >= HALF).count();
    (on as f64) < matte.len() as f64 * EMPTY_SHARE
}

/// (seen, soft) pixel counts: soft / seen is how see-through the subject is (`softCounts`).
pub fn soft_counts(matte: &[u8]) -> (usize, usize) {
    let seen = matte.iter().filter(|v| **v >= SEEN).count();
    let soft = matte.iter().filter(|v| **v >= SEEN && **v < FIRM).count();
    (seen, soft)
}

/// The subject's box in shares of the picture [x0, y0, x1, y1], rounded to 0.001, or None.
pub fn matte_box(matte: &[u8], width: usize, height: usize) -> Option<[f64; 4]> {
    let (mut x0, mut y0, mut x1, mut y1) = (width, height, 0, 0);
    let mut any = false;
    for y in 0..height {
        for x in 0..width {
            if matte[y * width + x] >= HALF {
                x0 = x0.min(x);
                x1 = x1.max(x);
                y0 = y0.min(y);
                y1 = y1.max(y);
                any = true;
            }
        }
    }
    let r = |v: f64| (v * 1000.0).round() / 1000.0;
    any.then(|| {
        [
            r(x0 as f64 / width as f64),
            r(y0 as f64 / height as f64),
            r((x1 + 1) as f64 / width as f64),
            r((y1 + 1) as f64 / height as f64),
        ]
    })
}

/// The long side (px) a matte is shrunk to before its shape is read (`matteBoxes`' side).
pub const SHAPE_SIDE: f64 = 160.0;
/// A straight run of outline pixels this long (share of the matte box's side, at least 6 pixels)
/// is a line (`silhouette.js` RUN).
const RUN: f64 = 0.25;

/// The size a `width` x `height` matte is read at for its shape: at most 160 px on its long side,
/// each side at least 2 (`readMatteFrames`).
pub fn shape_size(width: usize, height: usize) -> (usize, usize) {
    let factor = (SHAPE_SIDE / width.max(height).max(1) as f64).min(1.0);
    let side = |v: usize| ((v as f64 * factor + 0.5).floor() as usize).max(2);
    (side(width), side(height))
}

/// A matte's shape facts (`silhouette.js` matteShape), pixels at `level` or more being the subject:
/// [cover: share of the picture, straight: share of its outline on the picture's edge or on a
/// straight horizontal or vertical run of at least a quarter of its box's side], each rounded to
/// 0.001, or None when empty.
pub fn matte_shape(matte: &[u8], width: usize, height: usize, level: u8) -> Option<[f64; 2]> {
    let on = |x: isize, y: isize| {
        x >= 0
            && y >= 0
            && (x as usize) < width
            && (y as usize) < height
            && matte[y as usize * width + x as usize] >= level
    };
    let (mut count, mut x0, mut y0, mut x1, mut y1) = (0usize, width, height, 0usize, 0usize);
    let mut edge = vec![0u8; width * height];
    for y in 0..height {
        for x in 0..width {
            let (xi, yi) = (x as isize, y as isize);
            if !on(xi, yi) {
                continue;
            }
            count += 1;
            x0 = x0.min(x);
            x1 = x1.max(x);
            y0 = y0.min(y);
            y1 = y1.max(y);
            let framed = x == 0 || y == 0 || x == width - 1 || y == height - 1;
            if framed || !on(xi - 1, yi) || !on(xi + 1, yi) || !on(xi, yi - 1) || !on(xi, yi + 1) {
                edge[y * width + x] = if framed { 2 } else { 1 };
            }
        }
    }
    if count == 0 {
        return None;
    }
    let mut straight = vec![false; width * height];
    let long_row = (RUN * (x1 - x0 + 1) as f64).max(6.0);
    let long_column = (RUN * (y1 - y0 + 1) as f64).max(6.0);
    // Horizontal runs of outline pixels whose outside is on the same side (a flat top or bottom).
    for y in 0..height {
        for side in [-1isize, 1] {
            let mut start: Option<usize> = None;
            for x in 0..=width {
                let lined =
                    x < width && edge[y * width + x] == 1 && !on(x as isize, y as isize + side);
                if lined && start.is_none() {
                    start = Some(x);
                }
                if let (false, Some(s)) = (lined, start) {
                    if (x - s) as f64 >= long_row {
                        straight[y * width + s..y * width + x].fill(true);
                    }
                    start = None;
                }
            }
        }
    }
    for x in 0..width {
        for side in [-1isize, 1] {
            let mut start: Option<usize> = None;
            for y in 0..=height {
                let lined =
                    y < height && edge[y * width + x] == 1 && !on(x as isize + side, y as isize);
                if lined && start.is_none() {
                    start = Some(y);
                }
                if let (false, Some(s)) = (lined, start) {
                    if (y - s) as f64 >= long_column {
                        for k in s..y {
                            straight[k * width + x] = true;
                        }
                    }
                    start = None;
                }
            }
        }
    }
    let (mut outline, mut flat) = (0usize, 0usize);
    for (index, e) in edge.iter().enumerate() {
        if *e == 0 {
            continue;
        }
        outline += 1;
        if *e == 2 || straight[index] {
            flat += 1;
        }
    }
    let r = |v: f64| (v * 1000.0 + 0.5).floor() / 1000.0;
    Some([
        r(count as f64 / (width * height) as f64),
        r(flat as f64 / outline as f64),
    ])
}

// The temporal median over five frames (`createSteadier`, radius 2). A solid piece the median
// drops (13 of the 25 pixels around it dropped too) comes back when it moved there.
const REACH: usize = 2;
const SOLID: u32 = 13;

/// Sums of a 0/1 bitmap over the (2 REACH + 1)^2 square around each pixel (whole picture).
fn box_sums(bits: &[u8], width: usize, height: usize) -> impl Fn(usize, usize) -> u32 + '_ {
    let w = width + 1;
    let mut table = vec![0u32; w * (height + 1)];
    for y in 0..height {
        let mut run = 0u32;
        for x in 0..width {
            run += u32::from(bits[y * width + x]);
            table[(y + 1) * w + x + 1] = table[y * w + x + 1] + run;
        }
    }
    move |x: usize, y: usize| {
        let (ax, bx) = (x.saturating_sub(REACH), (x + REACH).min(width - 1) + 1);
        let (ay, by) = (y.saturating_sub(REACH), (y + REACH).min(height - 1) + 1);
        table[by * w + bx] + table[ay * w + ax] - table[ay * w + bx] - table[by * w + ax]
    }
}

fn median5(mut v: [u8; 5]) -> u8 {
    v.sort_unstable();
    v[2]
}

/// Steadies a stream of mattes: push gives the frames that are ready (two frames later), finish the
/// rest. At the clip's ends the window repeats the first or last frame. Each frame carries a value
/// of the caller's (its picture) that comes out with it.
pub struct Steadier<T> {
    width: usize,
    height: usize,
    frames: std::collections::VecDeque<(Vec<u8>, usize, T)>,
    first: usize,
    next: usize,
    total: usize,
}

impl<T: Clone> Steadier<T> {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            frames: std::collections::VecDeque::new(),
            first: 0,
            next: 0,
            total: 0,
        }
    }

    fn at(&self, index: isize) -> &(Vec<u8>, usize, T) {
        let clamped = index.clamp(0, self.total as isize - 1) as usize;
        &self.frames[clamped - self.first]
    }

    fn steady(&self, index: usize) -> (Vec<u8>, T) {
        let i = index as isize;
        let (c, _, extra) = self.at(i);
        let (a, b, d, e) = (
            &self.at(i - 2).0,
            &self.at(i - 1).0,
            &self.at(i + 1).0,
            &self.at(i + 2).0,
        );
        let size = self.width * self.height;
        let mut out = vec![0u8; size];
        let mut dropped = vec![0u8; size];
        let mut count = 0u32;
        for k in 0..size {
            let v = c[k];
            if a[k] == v && b[k] == v && d[k] == v && e[k] == v {
                out[k] = v;
                continue;
            }
            out[k] = median5([a[k], b[k], v, d[k], e[k]]);
            if v >= HALF && out[k] < HALF {
                dropped[k] = 1;
                count += 1;
            }
        }
        if count >= SOLID {
            let area = |j: isize| self.at(j).1 as i64;
            let extra_area = area(i) - area(i - 1).max(area(i + 1));
            if extra_area <= i64::from(count) / 2 {
                let near = box_sums(&dropped, self.width, self.height);
                let mut solid = vec![0u8; size];
                let mut any = false;
                for y in 0..self.height {
                    for x in 0..self.width {
                        let k = y * self.width + x;
                        if dropped[k] == 1 && near(x, y) >= SOLID {
                            solid[k] = 1;
                            any = true;
                        }
                    }
                }
                if any {
                    let keep = box_sums(&solid, self.width, self.height);
                    for y in 0..self.height {
                        for x in 0..self.width {
                            let k = y * self.width + x;
                            if c[k] > out[k] && keep(x, y) > 0 {
                                out[k] = c[k];
                            }
                        }
                    }
                }
            }
        }
        (out, extra.clone())
    }

    fn trim(&mut self) {
        while !self.frames.is_empty() && self.first + REACH < self.next {
            self.frames.pop_front();
            self.first += 1;
        }
    }

    pub fn push(&mut self, matte: Vec<u8>, extra: T) -> Vec<(Vec<u8>, T)> {
        let area = matte.iter().filter(|v| **v >= HALF).count();
        self.frames.push_back((matte, area, extra));
        self.total += 1;
        let mut ready = Vec::new();
        while self.next + REACH < self.total {
            ready.push(self.steady(self.next));
            self.next += 1;
            self.trim();
        }
        ready
    }

    pub fn finish(&mut self) -> Vec<(Vec<u8>, T)> {
        let mut ready = Vec::new();
        while self.next < self.total {
            ready.push(self.steady(self.next));
            self.next += 1;
            self.trim();
        }
        ready
    }
}

/// A matte under this share of the last good one's area is a frame where Vision lost the subject
/// (`LOST_SHARE` in output.mjs); before any good one, under LOST_FIRST of the picture.
pub const LOST_SHARE: f64 = 0.35;
const LOST_FIRST: f64 = 0.002;
/// How many lost frames wait for the next good one (`HOLD`). A longer gap is the subject gone,
/// not lost: its frames stay as Vision found them.
pub const HOLD: usize = 12;

/// The matte's area in whole pixels (a soft pixel counts its share).
fn area(matte: &[u8]) -> f64 {
    matte.iter().map(|v| f64::from(*v)).sum::<f64>() / 255.0
}

/// Holds the last good shape over frames where Vision lost the subject (output.mjs, a stand-in
/// gate without a plate): a lost frame waits for the next good one, then takes the matte of the
/// nearer good neighbor (the earlier on a tie). Frames come out in order; `held` counts the ones
/// given a neighbor's matte.
pub struct Holder<T> {
    pixels: usize,
    last: Option<(Vec<u8>, f64, usize)>,
    waiting: std::collections::VecDeque<(Vec<u8>, T, usize)>,
    /// The gap ran past HOLD: its frames go out as found until a good one.
    gone: bool,
    next: usize,
    pub held: usize,
}

impl<T> Holder<T> {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            pixels: width * height,
            last: None,
            waiting: std::collections::VecDeque::new(),
            gone: false,
            next: 0,
            held: 0,
        }
    }

    /// A holder of a 0 x 0 picture passes every frame straight through.
    pub fn push(&mut self, matte: Vec<u8>, extra: T) -> Vec<(Vec<u8>, T)> {
        if self.pixels == 0 {
            return vec![(matte, extra)];
        }
        let index = self.next;
        self.next += 1;
        let size = area(&matte);
        let lost = match &self.last {
            Some((_, last, _)) => size < last * LOST_SHARE,
            None => size < self.pixels as f64 * LOST_FIRST,
        };
        if lost {
            if self.gone {
                return vec![(matte, extra)];
            }
            self.waiting.push_back((matte, extra, index));
            if self.waiting.len() > HOLD {
                self.gone = true;
                return self.waiting.drain(..).map(|(m, e, _)| (m, e)).collect();
            }
            return Vec::new();
        }
        self.gone = false;
        let mut out = self.release(Some((&matte, index)));
        self.last = Some((matte.clone(), size, index));
        out.push((matte, extra));
        out
    }

    /// The frames still waiting, each with the nearer good neighbor's matte.
    fn release(&mut self, next: Option<(&Vec<u8>, usize)>) -> Vec<(Vec<u8>, T)> {
        let mut out = Vec::with_capacity(self.waiting.len());
        while let Some((matte, extra, index)) = self.waiting.pop_front() {
            let gate = match (&self.last, next) {
                (None, Some((m, _))) => Some(m),
                (Some((m, _, _)), None) => Some(m),
                (Some((before, _, at)), Some((after, then))) => {
                    Some(if index - at <= then - index {
                        before
                    } else {
                        after
                    })
                }
                (None, None) => None,
            };
            match gate {
                Some(gate) => {
                    self.held += 1;
                    out.push((gate.clone(), extra));
                }
                None => out.push((matte, extra)),
            }
        }
        out
    }

    pub fn finish(&mut self) -> Vec<(Vec<u8>, T)> {
        self.release(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_matte_is_cleaned_steadied_and_finished_like_the_original() {
        // A 40x30 square subject with a one-pixel hole, stopping one row short of the bottom.
        let (w, h) = (40, 30);
        let mut matte = vec![0u8; w * h];
        for y in 10..29 {
            for x in 10..30 {
                matte[y * w + x] = 255;
            }
        }
        matte[15 * w + 15] = 0;
        let filled = fill_holes(&matte, w, h, HOLE_SHARE * 10.0);
        assert_eq!(filled[15 * w + 15], 255);
        assert_eq!(matte_box(&filled, w, h), Some([0.25, 0.333, 0.75, 0.967]));
        // The square's whole outline is straight; a disc's is not (`matteShape`).
        assert_eq!(matte_shape(&filled, w, h, 128), Some([0.317, 1.0]));
        let disc: Vec<u8> = (0..w * h)
            .map(|i| {
                let (dx, dy) = ((i % w) as f64 - 20.0, (i / w) as f64 - 15.0);
                if dx * dx + dy * dy <= 100.0 { 255 } else { 0 }
            })
            .collect();
        let round_shape = matte_shape(&disc, w, h, 128).expect("a disc");
        assert!(round_shape[1] < 0.2, "{round_shape:?}");
        assert_eq!(matte_shape(&vec![0u8; w * h], w, h, 128), None);
        assert_eq!(
            (shape_size(1920, 1080), shape_size(40, 30)),
            ((160, 90), (40, 30))
        );
        // Grown by 2 px the square reaches 2 px further; feathered, its edge is soft.
        let grown = grow(&filled, w, h, 2.0);
        assert_eq!((grown[20 * w + 8], grown[20 * w + 7]), (255, 0));
        let soft = feather(&filled, w, h, 4.0);
        assert!(
            soft[20 * w + 10] > 60 && soft[20 * w + 10] < 200,
            "{}",
            soft[20 * w + 10]
        );
        // Faded open edges halve the row next to the bottom; extended ones carry it to the border.
        let faded = finish_matte(&filled, w, h, 0.0, 0.0, 3.0);
        assert_eq!(faded[28 * w + 20], 128);
        let extended = finish_matte(&filled, w, h, 0.0, 0.0, -3.0);
        assert_eq!((filled[29 * w + 20], extended[29 * w + 20]), (0, 255));
        // A one-frame flash of subject is dropped by the five-frame median; a steady one stays.
        let mut steadier = Steadier::new(w, h);
        let mut out = Vec::new();
        for frame in 0..5 {
            let mut m = filled.clone();
            if frame == 2 {
                m[2 * w + 2] = 255;
            }
            out.extend(steadier.push(m, frame));
        }
        out.extend(steadier.finish());
        assert_eq!(out.len(), 5);
        assert_eq!(out[2].1, 2);
        assert_eq!((out[2].0[2 * w + 2], out[2].0[20 * w + 20]), (0, 255));
        assert!(!is_empty(&out[0].0) && is_empty(&vec![0u8; w * h]));
    }

    #[test]
    fn a_clip_on_twos_looks_drawn_and_a_moving_or_still_one_does_not() {
        let size = 16;
        let clip = |picture: &dyn Fn(usize) -> u8| -> Vec<u8> {
            (0..12).flat_map(|f| vec![picture(f); size]).collect()
        };
        // On twos: a new picture every second frame; every step either holds or moves.
        let on_twos = held_share(&clip(&|f| (f / 2 * 10) as u8), size);
        let moving = held_share(&clip(&|f| (f * 10) as u8), size);
        let still = held_share(&clip(&|_| 90), size);
        assert!(on_twos >= DRAWN_HELD, "{on_twos}");
        assert_eq!((moving, still), (0.0, 0.0));
    }

    #[test]
    fn a_lost_subject_holds_the_nearest_found_shape_over_a_short_gap_only() {
        let (w, h) = (40, 30);
        let mut found = vec![0u8; w * h];
        found[..300].fill(255);
        let mut other = vec![0u8; w * h];
        other[600..900].fill(255);
        let none = vec![0u8; w * h];
        // found, 3 lost, other: the first two lost take found (nearer or a tie), the third other.
        let mut holder = Holder::new(w, h);
        let mut out = Vec::new();
        for (k, m) in [&found, &none, &none, &none, &other]
            .into_iter()
            .enumerate()
        {
            out.extend(holder.push(m.clone(), k));
        }
        out.extend(holder.finish());
        let order: Vec<usize> = out.iter().map(|(_, k)| *k).collect();
        assert_eq!(order, [0, 1, 2, 3, 4]);
        assert!(out[1].0 == found && out[2].0 == found && out[3].0 == other);
        assert_eq!(holder.held, 3);
        // A gap longer than HOLD frames is the subject gone: those frames stay empty.
        let mut holder = Holder::new(w, h);
        let mut out = holder.push(found.clone(), 0);
        for k in 1..=HOLD + 3 {
            out.extend(holder.push(none.clone(), k));
        }
        out.extend(holder.push(found.clone(), 99));
        out.extend(holder.finish());
        assert_eq!(out.len(), HOLD + 5);
        assert!(out[1..=HOLD + 3].iter().all(|(m, _)| is_empty(m)));
        assert_eq!(holder.held, 0);
    }
}
