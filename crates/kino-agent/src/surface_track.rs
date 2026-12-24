//! `track {surface}` and `track {corners}`: a flat surface of a shot (the ground, a wall, a table,
//! a phone's screen), found in one frame and followed through the others, so that a layer pinned
//! to it lies on it in perspective.
//!
//! `surface` is one spot: how near everything is there (the depth model) says how the surface
//! leans and what else belongs to it. `corners` are the four corners of a flat rectangle. Each
//! frame is then lined up with the frame the surface was picked in, on the surface's own pixels,
//! so small errors do not add up; only when too little of it is left does a later frame take over.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

use kino_geom::Surface;

use crate::clean_background::{
    Homography, Level, Measured, STILL, inverse, motion_from, moved, solve, times,
};

/// The long side of the pictures the surface is followed on.
const SIDE: f64 = 960.0;
/// The longest stretch one surface is followed (each second is 15 MB of small gray pictures).
pub(crate) const MAX_SECONDS: f64 = 30.0;
/// The lining up starts at the smallest size that still shows this many pixels of the surface.
const SMALLEST: usize = 180;
/// Frames less like the first one than this take the frame before them as their start.
const LIKE: f64 = 0.75;
/// The camera's width of view, which one picture cannot tell: focal length over picture width.
const FOCAL: f64 = 1.1;
/// A direction with less change of brightness a pixel than this goes on as it went before.
const FIRM: f64 = 0.6;
/// Under this much change of brightness a pixel, a surface can slide along itself.
const DETAIL: f64 = 1.5;
/// Around the picked spot, how far (of the picture's width) the surface is looked for.
const REACH: f64 = 0.32;

/// What the agent pointed at, in pixels of the small picture.
pub(crate) enum Pick {
    /// One spot, and how near everything is in that frame (values, width, height).
    Spot([f64; 2], (Vec<f32>, usize, usize)),
    /// Top left, top right, bottom right, bottom left.
    Corners([[f64; 2]; 4]),
}

/// A surface in one frame: where its places show, and which pixels are on it.
struct Found {
    /// From the surface's own measure (its middle is 0) to pixels of the small picture.
    to: [f64; 9],
    open: Vec<bool>,
    /// Width over height, for a surface given by its corners.
    shape: Option<f64>,
}

/// A followed surface: `(file second, where it shows in the small picture, confidence)`.
pub(crate) struct Followed {
    pub(crate) rows: Vec<(f64, [f64; 9], f64)>,
    pub(crate) shape: Option<f64>,
    pub(crate) size: (usize, usize),
    /// How many degrees the surface leans away from facing the camera.
    pub(crate) lean: f64,
    /// The surface has nearly no detail along one direction, so it can slide that way.
    pub(crate) slides: bool,
}

pub(crate) fn small_size(width: u32, height: u32) -> (usize, usize) {
    let scale = (SIDE / f64::from(width.max(height))).min(1.0);
    let even = |v: u32| (2.0 * (f64::from(v) * scale / 2.0).round()).max(2.0) as usize;
    (even(width), even(height))
}

pub(crate) fn decode(
    source: &Path,
    start: f64,
    frames: usize,
    fps: f64,
    (w, h): (usize, usize),
) -> Result<Vec<Vec<u8>>, String> {
    let mut child = Command::new(kino_render_gpu::FfmpegPipeConfig::default().ffmpeg_path)
        .args(["-hide_banner", "-nostdin", "-v", "error", "-ss"])
        .arg(format!("{start:.3}"))
        .arg("-i")
        .arg(source)
        .args(["-map", "0:V:0", "-an", "-sn", "-dn", "-vf"])
        .arg(format!(
            "fps=fps={fps}:round=near,scale={w}:{h}:flags=area,format=gray"
        ))
        .args(["-frames:v", &frames.to_string()])
        .args(["-f", "rawvideo", "pipe:1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("FFmpeg did not start: {e}"))?;
    let mut out = child.stdout.take().ok_or("FFmpeg gave no output.")?;
    let mut all = Vec::with_capacity(frames);
    let mut frame = vec![0u8; w * h];
    while all.len() < frames && out.read_exact(&mut frame).is_ok() {
        all.push(frame.clone());
    }
    drop(out);
    let _ = child.wait();
    Ok(all)
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn unit(a: [f64; 3]) -> [f64; 3] {
    let long = a.iter().map(|v| v * v).sum::<f64>().sqrt().max(1e-12);
    a.map(|v| v / long)
}

/// The flat thing under the spot: nearness grows evenly across a flat thing, so the biggest even
/// slope around the spot is the surface, and the pixels on that slope belong to it.
fn at_spot(
    spot: [f64; 2],
    (near, gw, gh): &(Vec<f32>, usize, usize),
    (w, h): (usize, usize),
) -> Result<Found, String> {
    let (gw, gh) = (*gw, *gh);
    let (sx, sy) = (w as f64 / gw as f64, h as f64 / gh as f64);
    let mut all: Vec<f32> = near.iter().copied().step_by(7).collect();
    let end = all.len() / 200;
    let far = f64::from(*all.select_nth_unstable_by(end, f32::total_cmp).1);
    let top = all.len() - 1 - all.len() / 200;
    let spread = f64::from(*all.select_nth_unstable_by(top, f32::total_cmp).1) - far;
    if spread < 1e-3 {
        return Err("the frame shows no depth at all there".into());
    }
    // Far things differ little in nearness, so how much a pixel may be off goes by the spot's own.
    let here =
        near[((spot[1] / sy) as usize).min(gh - 1) * gw + ((spot[0] / sx) as usize).min(gw - 1)];
    let limit = spread * 0.003 + (f64::from(here) - far).max(0.0) * 0.03;
    let mut slope = [0.0, 0.0, 0.0];
    let mut reach = 0.05;
    for round in 0..14 {
        let (mut m, mut r) = ([[0.0; 3]; 3], [0.0; 3]);
        let mut kept = 0;
        for y in 0..gh {
            for x in 0..gw {
                let (px, py) = (
                    (x as f64 + 0.5) * sx - spot[0],
                    (y as f64 + 0.5) * sy - spot[1],
                );
                let (px, py) = (px / w as f64, py / w as f64);
                if px.hypot(py) > reach {
                    continue;
                }
                let value = f64::from(near[y * gw + x]);
                let off = value - (slope[0] * px + slope[1] * py + slope[2]);
                if round > 2 && off.abs() > limit {
                    continue;
                }
                kept += 1;
                let row = [px, py, 1.0];
                for i in 0..3 {
                    r[i] += row[i] * value;
                    for j in 0..3 {
                        m[i][j] += row[i] * row[j];
                    }
                }
            }
        }
        if kept < 30 {
            return Err("nothing flat was found at that spot".into());
        }
        slope = solve(m, r, 3).ok_or("nothing flat was found at that spot")?;
        reach = (reach * 1.25).min(REACH);
    }
    let on = |x: usize, y: usize| {
        let (px, py) = (
            (x as f64 + 0.5) * sx - spot[0],
            (y as f64 + 0.5) * sy - spot[1],
        );
        let (px, py) = (px / w as f64, py / w as f64);
        let off = f64::from(near[y * gw + x]) - (slope[0] * px + slope[1] * py + slope[2]);
        px.hypot(py) <= REACH && off.abs() <= limit
    };
    let grid: Vec<bool> = (0..gw * gh).map(|i| on(i % gw, i / gw)).collect();
    let grid = one_piece(&grid, (gw, gh), [spot[0] / sx, spot[1] / sy]);
    let open = (0..w * h)
        .map(|at| {
            let (x, y) = ((at % w) as f64 + 0.5, (at / w) as f64 + 0.5);
            grid[((y / sy) as usize).min(gh - 1) * gw + ((x / sx) as usize).min(gw - 1)]
        })
        .collect();
    // The model only says what is nearer than what. A sky is out of reach; with no sky in the
    // picture, the farthest thing (a back wall) still is some way in front of that.
    let sky = near
        .iter()
        .filter(|v| f64::from(**v) - far < spread * 0.005);
    let far = if sky.count() * 25 > near.len() {
        far
    } else {
        far - spread * 0.1
    };
    // Nearness along the picture, counted from out of reach, is the surface's own direction.
    let at = [
        (spot[0] - w as f64 / 2.0) / w as f64,
        (spot[1] - h as f64 / 2.0) / w as f64,
    ];
    let here = slope[2] - far;
    if here <= spread * 0.01 {
        return Err("that spot is out of reach (the sky?)".into());
    }
    let middle = here - slope[0] * at[0] - slope[1] * at[1];
    let away = unit([slope[0] * FOCAL, slope[1] * FOCAL, middle]);
    let right = unit(std::array::from_fn(|i| {
        f64::from(u8::from(i == 0)) - away[0] * away[i]
    }));
    let down = cross(away, right);
    let point = [at[0] / FOCAL, at[1] / FOCAL, 1.0];
    Ok(Found {
        to: seen(right, down, point, (w, h)),
        open,
        shape: None,
    })
}

/// The part of the marks that hangs together around the spot, without specks and pinholes.
fn one_piece(marks: &[bool], (w, h): (usize, usize), spot: [f64; 2]) -> Vec<bool> {
    const AROUND: usize = 4;
    // Sums of everything above and to the left make each count four reads.
    let mut sums = vec![0u32; (w + 1) * (h + 1)];
    for y in 0..h {
        let mut line = 0;
        for x in 0..w {
            line += u32::from(marks[y * w + x]);
            sums[(y + 1) * (w + 1) + x + 1] = sums[y * (w + 1) + x + 1] + line;
        }
    }
    let mostly = |x: usize, y: usize| {
        let (x0, y0) = (x.saturating_sub(AROUND), y.saturating_sub(AROUND));
        let (x1, y1) = ((x + AROUND + 1).min(w), (y + AROUND + 1).min(h));
        let at = |x: usize, y: usize| sums[y * (w + 1) + x];
        let on = at(x1, y1) + at(x0, y0) - at(x0, y1) - at(x1, y0);
        on as usize * 5 > (x1 - x0) * (y1 - y0) * 3
    };
    let mut out = vec![false; w * h];
    let start = (
        (spot[0].max(0.0) as usize).min(w - 1),
        (spot[1].max(0.0) as usize).min(h - 1),
    );
    let mut next = vec![start];
    while let Some((x, y)) = next.pop() {
        if out[y * w + x] || !mostly(x, y) {
            continue;
        }
        out[y * w + x] = true;
        next.extend((x > 0).then(|| (x - 1, y)));
        next.extend((y > 0).then(|| (x, y - 1)));
        next.extend((x + 1 < w).then_some((x + 1, y)));
        next.extend((y + 1 < h).then_some((x, y + 1)));
    }
    out
}

/// Where a plane shows: `right` and `down` are its own directions and `point` its middle, in front
/// of an eye that looks along z.
fn seen(right: [f64; 3], down: [f64; 3], point: [f64; 3], (w, h): (usize, usize)) -> [f64; 9] {
    let focal = FOCAL * w as f64;
    let row = |v: [f64; 3]| {
        [
            focal * v[0] + w as f64 / 2.0 * v[2],
            focal * v[1] + h as f64 / 2.0 * v[2],
            v[2],
        ]
    };
    let (a, b, c) = (row(right), row(down), row(point));
    let to = [a[0], b[0], c[0], a[1], b[1], c[1], a[2], b[2], c[2]];
    to.map(|v| v / to[8])
}

/// The rectangle whose corners were given: its measure runs from -0.5 to 0.5 both ways.
fn at_corners(corners: [[f64; 2]; 4], (w, h): (usize, usize)) -> Result<Found, String> {
    let page = [[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]];
    let (mut m, mut r) = ([[0.0; 8]; 8], [0.0; 8]);
    for (i, (p, c)) in page.iter().zip(&corners).enumerate() {
        let ([u, v], [x, y]) = (*p, *c);
        m[i * 2] = [u, v, 1.0, 0.0, 0.0, 0.0, -u * x, -v * x];
        m[i * 2 + 1] = [0.0, 0.0, 0.0, u, v, 1.0, -u * y, -v * y];
        (r[i * 2], r[i * 2 + 1]) = (x, y);
    }
    let turns: Vec<f64> = (0..4)
        .map(|i| {
            let [a, b, c] = [corners[i], corners[(i + 1) % 4], corners[(i + 2) % 4]];
            (b[0] - a[0]) * (c[1] - b[1]) - (b[1] - a[1]) * (c[0] - b[0])
        })
        .collect();
    let [a, b, c, d, e, f, g, i] = solve(m, r, 8)
        .filter(|_| turns.iter().all(|t| *t > 1.0))
        .ok_or("the four corners must go around one flat rectangle: top left, top right, bottom right, bottom left")?;
    let to = [a, b, c, d, e, f, g, i, 1.0];
    // Its true shape: both sides as they would be right in front of the eye.
    let focal = FOCAL * w as f64;
    let long = |x: f64, y: f64, z: f64| {
        let (x, y) = (x - w as f64 / 2.0 * z, y - h as f64 / 2.0 * z);
        ((x / focal).powi(2) + (y / focal).powi(2) + z * z).sqrt()
    };
    let shape = (long(a, d, g) / long(b, e, i).max(1e-9)).clamp(0.1, 10.0);
    // A little more than the rectangle: what is on a screen changes, its frame does not.
    let back = inverse(&to);
    let open = (0..w * h)
        .map(|at| {
            let (u, v) = moved(&back, (at % w) as f64 + 0.5, (at / w) as f64 + 0.5);
            u.abs() < 0.58 && v.abs() < 0.58
        })
        .collect();
    Ok(Found {
        to,
        open,
        shape: Some(shape),
    })
}

/// The picture at half the size again and again, while its smallest size still shows `SMALLEST`
/// pixels of the surface, or `sizes` times.
fn measured(
    gray: &[u8],
    open: Option<&[bool]>,
    (w, h): (usize, usize),
    sizes: Option<usize>,
) -> Measured {
    let mut level = Level {
        w,
        h,
        luma: gray.iter().map(|v| f32::from(*v)).collect(),
        open: open.map_or_else(|| vec![true; w * h], <[bool]>::to_vec),
        least: 0,
        firm: FIRM,
    };
    let mut levels = Vec::new();
    loop {
        let shown = level.open.iter().filter(|open| **open).count();
        level.least = shown / 4;
        let next = level.half();
        let left = next.open.iter().filter(|open| **open).count();
        levels.push(level);
        let more = match sizes {
            Some(sizes) => levels.len() < sizes,
            None => left >= SMALLEST && next.w.min(next.h) > 16,
        };
        if !more {
            break;
        }
        level = next;
    }
    levels.reverse();
    Measured(levels)
}

/// How alike the surface looks in both frames once lined up, 0 to 1, and the share of it in view.
fn alike(a: &Measured, b: &Measured, to: &Homography) -> (f64, f64) {
    let at = a.0.len().saturating_sub(2);
    let (a, b) = (&a.0[at], &b.0[at]);
    let (mut all, mut pairs) = (0usize, Vec::new());
    for y in 0..a.h {
        for x in 0..a.w {
            if !a.open[y * a.w + x] {
                continue;
            }
            all += 1;
            let (px, py) = a.place(x as f64, y as f64);
            let (qx, qy) = moved(to, px, py);
            let (qx, qy) = b.pixel(qx, qy);
            if let Some(v) = b.at(qx, qy) {
                pairs.push((f64::from(a.luma[y * a.w + x]), f64::from(v)));
            }
        }
    }
    let n = pairs.len().max(1) as f64;
    let (ma, mb) = pairs
        .iter()
        .fold((0.0, 0.0), |s, p| (s.0 + p.0 / n, s.1 + p.1 / n));
    let (mut both, mut va, mut vb) = (0.0, 1e-6, 1e-6);
    for (p, q) in &pairs {
        both += (p - ma) * (q - mb);
        va += (p - ma) * (p - ma);
        vb += (q - mb) * (q - mb);
    }
    (
        (both / (va * vb).sqrt()).max(0.0),
        pairs.len() as f64 / all.max(1) as f64,
    )
}

/// The surface's pixels in a later frame: the first frame's, moved.
fn carried(open: &[bool], to: &Homography, (w, h): (usize, usize)) -> Vec<bool> {
    let back = inverse(to);
    let half = w as f64 / 2.0;
    let middle = h as f64 / 2.0;
    (0..w * h)
        .map(|at| {
            let (x, y) = ((at % w) as f64 + 0.5, (at / w) as f64 + 0.5);
            let (u, v) = moved(&back, x / half - 1.0, (y - middle) / half);
            let (x, y) = ((u + 1.0) * half, v * half + middle);
            x >= 0.0
                && y >= 0.0
                && (x as usize) < w
                && (y as usize) < h
                && open[y as usize * w + x as usize]
        })
        .collect()
}

/// The middle of the surface's pixels and the corners of the box around them, in the shared
/// measure.
fn outline(open: &[bool], (w, h): (usize, usize)) -> [(f64, f64); 5] {
    let (mut low, mut high, mut sum, mut count) = ((w, h), (0, 0), (0, 0), 0);
    for at in (0..w * h).filter(|at| open[*at]) {
        let (x, y) = (at % w, at / w);
        low = (low.0.min(x), low.1.min(y));
        high = (high.0.max(x), high.1.max(y));
        sum = (sum.0 + x, sum.1 + y);
        count += 1;
    }
    let half = w as f64 / 2.0;
    let place = |x: usize, y: usize| (x as f64 / half - 1.0, (y as f64 - h as f64 / 2.0) / half);
    let count = count.max(1);
    [
        place(sum.0 / count, sum.1 / count),
        place(low.0, low.1),
        place(high.0, low.1),
        place(high.0, high.1),
        place(low.0, high.1),
    ]
}

/// Whether a real camera could have gone from one place to the other in `frames` frames: the
/// surface stays in front of it, and its middle grows and moves a little a frame.
fn believable(
    outline: &[(f64, f64); 5],
    from: &Homography,
    to: &Homography,
    frames: usize,
) -> bool {
    let depth = |m: &Homography, (x, y): (f64, f64)| m[6] * x + m[7] * y + m[8];
    let middle = outline[0];
    // How long a short step right and a short step down from the middle come out.
    let step = |m: &Homography, (x, y): (f64, f64)| {
        let (a, b) = (
            moved(m, middle.0, middle.1),
            moved(m, middle.0 + x, middle.1 + y),
        );
        (a.0 - b.0).hypot(a.1 - b.1)
    };
    let frames = frames as f64;
    let grown = [(0.01, 0.0), (0.0, 0.01)].map(|by| step(to, by) / step(from, by));
    let (a, b) = (
        moved(from, middle.0, middle.1),
        moved(to, middle.0, middle.1),
    );
    let most = (1.0 + 0.15 * frames).min(2.5);
    outline
        .iter()
        .all(|p| depth(to, *p) > 0.15 * depth(to, middle))
        && grown.iter().all(|g| (1.0 / most..most).contains(g))
        && (a.0 - b.0).hypot(a.1 - b.1) < (0.25 * frames).min(1.0)
}

/// Follows the surface through `frames`, which start right after (or before) the first one.
/// Answers how the first frame's surface moved to each, and the confidence.
fn follow<'a>(
    first: &[u8],
    open: &[bool],
    frames: impl Iterator<Item = &'a Vec<u8>>,
    size: (usize, usize),
) -> Vec<(Homography, f64)> {
    let mut start = measured(first, Some(open), size, None);
    // From the first frame to `start`, to the last sure frame, and to the one before that.
    let (mut before_start, mut last, mut older) = (STILL, STILL, STILL);
    let mut previous: Option<&Vec<u8>> = None;
    let (outline, mut missed) = (outline(open, size), 0);
    let whole = open.iter().filter(|open| **open).count();
    let mut out: Vec<(Homography, f64)> = Vec::new();
    for gray in frames {
        let sizes = start.0.len();
        let now = measured(gray, None, size, Some(sizes));
        // As far again as from the frame before, or no farther.
        let on = times(&times(&last, &inverse(&older)), &last);
        let back = inverse(&before_start);
        let (on, still) = (times(&on, &back), times(&last, &back));
        let reach = now.0[0].w / 20;
        let mut found = motion_from(&start, &now, &[on, still], (&still, reach))
            .map(|to| (to, alike(&start, &now, &to)));
        if found.is_none_or(|(_, (like, view))| like < LIKE || view < 0.6)
            && let Some(before) = previous.filter(|_| missed == 0)
            && let still_seen = carried(open, &last, size)
            && still_seen.iter().filter(|open| **open).count() * 4 > whole
        {
            // The frame before looks more like this one: go on from there.
            let next = measured(before, Some(&still_seen), size, Some(sizes));
            let by = times(&last, &inverse(&older));
            if let Some(to) = motion_from(&next, &now, &[by, STILL], (&STILL, reach)) {
                let like = alike(&next, &now, &to);
                if found.is_none_or(|(_, old)| like.0 > old.0 + 0.05) {
                    (start, before_start) = (next, last);
                    found = Some((to, like));
                }
            }
        }
        if let Some((to, (like, _))) = found
            .map(|(to, like)| (times(&to, &before_start), like))
            .filter(|(to, (like, _))| {
                *like >= if missed > 0 { LIKE } else { 0.4 }
                    && believable(&outline, &last, to, missed + 1)
            })
        {
            older = if missed == 0 { last } else { to };
            last = to;
            missed = 0;
            out.push((last, like));
            previous = Some(gray);
        } else {
            older = last;
            missed += 1;
            out.push((last, 0.0));
        }
    }
    out
}

/// Finds the surface in the frame at file second `at` and follows it from `from` to `to`.
pub(crate) fn follow_surface(
    source: &Path,
    video: (u32, u32, f64),
    pick: &Pick,
    [at, from, to]: [f64; 3],
) -> Result<Followed, String> {
    let size = small_size(video.0, video.1);
    let fps = if video.2 > 0.0 {
        video.2.min(30.0)
    } else {
        30.0
    };
    // The frame on screen at a second is the last one that has begun by then.
    let on = |second: f64| ((second + 0.0005) * fps).floor().max(0.0) as usize;
    let (begin, picked) = (on(from), on(at));
    let start = begin as f64 / fps;
    let behind = picked - begin;
    // A hair early, so that the seek does not skip that very frame.
    let seek = (start - 0.1 / fps).max(0.0);
    let frames = decode(source, seek, on(to).max(picked) - begin + 1, fps, size)?;
    let first = frames
        .get(behind)
        .ok_or("the clip has no frame at that second")?;
    let found = match pick {
        Pick::Spot(spot, near) => at_spot(*spot, near, size)?,
        Pick::Corners(corners) => at_corners(*corners, size)?,
    };
    let w = size.0;
    if found.open.iter().filter(|open| **open).count() < 400 {
        return Err("that surface is too small in the picture to follow".into());
    }
    let (mut back, mut on) = rayon::join(
        || follow(first, &found.open, frames[..behind].iter().rev(), size),
        || follow(first, &found.open, frames[behind + 1..].iter(), size),
    );
    back.reverse();
    back.push((STILL, 1.0));
    back.append(&mut on);
    // From the shared measure (the middle is 0, half the width 1) back to pixels.
    let half = w as f64 / 2.0;
    let pixels = [
        half,
        0.0,
        half,
        0.0,
        half,
        size.1 as f64 / 2.0,
        0.0,
        0.0,
        1.0,
    ];
    let shared = times(&inverse(&pixels), &found.to);
    let rows = back
        .iter()
        .enumerate()
        .map(|(i, (to, sure))| {
            (
                start + i as f64 / fps,
                times(&pixels, &times(to, &shared)),
                *sure,
            )
        })
        .collect();
    Ok(Followed {
        rows,
        shape: found.shape,
        size,
        slides: least_detail(first, &found.open, size) < DETAIL,
        lean: lean_of(&found.to, size),
    })
}

/// How much brightness changes from pixel to pixel along the direction it changes least, over the
/// surface as a whole.
fn least_detail(gray: &[u8], open: &[bool], (w, h): (usize, usize)) -> f64 {
    let (mut xx, mut xy, mut yy, mut count) = (0.0, 0.0, 0.0, 0.0f64);
    for at in (w..w * (h - 1)).filter(|at| open[*at] && open[*at - 1] && open[*at + 1]) {
        if !(open[at - w] && open[at + w]) {
            continue;
        }
        let gx = (f64::from(gray[at + 1]) - f64::from(gray[at - 1])) / 2.0;
        let gy = (f64::from(gray[at + w]) - f64::from(gray[at - w])) / 2.0;
        (xx, xy, yy, count) = (xx + gx * gx, xy + gx * gy, yy + gy * gy, count + 1.0);
    }
    let (sum, apart) = (xx + yy, ((xx - yy).powi(2) + 4.0 * xy * xy).sqrt());
    ((sum - apart).max(0.0) / 2.0 / count.max(1.0)).sqrt()
}

/// How far a surface leans away from facing the eye, in degrees.
fn lean_of(to: &[f64; 9], (w, h): (usize, usize)) -> f64 {
    let focal = FOCAL * w as f64;
    let side = |i: usize| {
        unit([
            (to[i] - w as f64 / 2.0 * to[6 + i]) / focal,
            (to[3 + i] - h as f64 / 2.0 * to[6 + i]) / focal,
            to[6 + i],
        ])
    };
    let facing = unit(cross(side(0), side(1)));
    facing[2].abs().min(1.0).acos().to_degrees()
}

/// The surface as the scene shows it: `place` takes a pixel of the small picture to the scene
/// (`[a, b, c, d, e, f]`), `page` is how big the surface's own measure is in its pixels.
pub(crate) fn on_scene(to: &[f64; 9], place: [f64; 6], page: [f64; 2]) -> Option<Surface> {
    let [a, b, c, d, e, f] = place;
    let placed = [a, c, e, b, d, f, 0.0, 0.0, 1.0];
    let m = times(&placed, to);
    let m = [
        m[0] / page[0],
        m[1] / page[1],
        m[2],
        m[3] / page[0],
        m[4] / page[1],
        m[5],
        m[6] / page[0],
        m[7] / page[1],
    ];
    m.iter().all(|v| v.is_finite()).then_some(m)
}

#[cfg(test)]
mod call_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// A ground with its own pattern, seen by a camera that moved: brightness at a pixel.
    fn ground(seen: &[f64; 9], (w, h): (usize, usize)) -> Vec<u8> {
        let back = inverse(seen);
        (0..w * h)
            .map(|at| {
                let (u, v) = moved(&back, (at % w) as f64 + 0.5, (at / w) as f64 + 0.5);
                let wave =
                    (u * 21.0).sin() + (v * 17.0 + u * 5.0).sin() + (u * 9.0 - v * 13.0).cos();
                (128.0 + wave * 38.0) as u8
            })
            .collect()
    }

    #[test]
    fn a_spot_on_the_ground_is_found_and_followed_in_perspective() {
        let size = (320, 180);
        // A camera 1 above the ground that looks 12 degrees down and drives forward.
        let (sin, cos) = 12f64.to_radians().sin_cos();
        let camera = |ahead: f64, side: f64| {
            let point = [side, cos - (3.0 - ahead) * sin, sin + (3.0 - ahead) * cos];
            seen([1.0, 0.0, 0.0], [0.0, sin, -cos], point, size)
        };
        let first = camera(0.0, 0.0);
        let near = |y: usize| {
            // Nearness is one over the distance: the ground's, and nothing above its horizon.
            let y = (y as f64 + 0.5) / 90.0 * 180.0 - 90.0;
            ((y / (FOCAL * 320.0) * cos + sin) as f32).max(0.0)
        };
        let near: Vec<f32> = (0..160 * 90).map(|i| near(i / 160)).collect();
        let spot = moved(&first, 0.0, 0.0);
        let found = at_spot([spot.0, spot.1], &(near, 160, 90), size).expect("the ground");
        assert!((lean_of(&found.to, size) - 78.0).abs() < 1.5);

        let step = |i: usize| camera(i as f64 * 0.05, i as f64 * 0.02);
        let frames: Vec<Vec<u8>> = (1..=12).map(|i| ground(&step(i), size)).collect();
        let rows = follow(&ground(&first, size), &found.open, frames.iter(), size);
        let half = size.0 as f64 / 2.0;
        let pixels = [half, 0.0, half, 0.0, half, 90.0, 0.0, 0.0, 1.0];
        let to = times(&pixels, &times(&rows[11].0, &inverse(&pixels)));
        for (u, v) in [(0.0, 0.0), (-0.3, 0.2), (0.3, -0.3)] {
            let start = moved(&first, u, v);
            let (got, wanted) = (moved(&to, start.0, start.1), moved(&step(12), u, v));
            let off = (got.0 - wanted.0).hypot(got.1 - wanted.1);
            assert!(off < 0.6, "({u}, {v}) is {off} px off after 12 frames");
        }
        assert!(rows.iter().all(|r| r.1 > 0.9));
    }
}
