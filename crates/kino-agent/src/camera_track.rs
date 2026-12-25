//! `track {camera:true}`: how the real camera of a clip moved, kept as a track of the scene, and
//! `pin {to, spot}`: a layer that stands or lies at a spot of the filmed place while the shot moves.
//!
//! `spot_follow` follows many small spots of the clip and `kino_geom::solve` finds the camera from
//! them. The track keeps, for each frame, the 3 x 4 numbers that take a place of the filmed world
//! to scene pixels, and some of the spots' places in 3D. A flat layer is then a surface seen by
//! that camera, drawn like any other surface. A script layer gets the camera itself.

use std::path::{Path, PathBuf};
use std::time::Instant;

use kino_geom::Surface;
use kino_geom::solve::{Solved, Unsolved, improve, solve};
use kino_schema::{CameraRoom, CameraRow, Layer, LayerPin, Scene, SceneTrack};
use serde_json::{Value, json};

use crate::spot_again::look_again;
use crate::spot_follow;
use crate::surface_track::{decode, small_size};
use crate::track_op::{number_list, picture_on_scene, round};

type V3 = [f64; 3];

/// The longest stretch one camera is solved for (each second is 15 MB of small gray pictures).
pub(crate) const MAX_SECONDS: f64 = 30.0;
/// Places of spots kept with the track.
const MOST_POINTS: usize = 600;
/// The spots nearest to the picked one say how the ground or wall lies there.
const NEAREST: usize = 24;

/// A clip whose camera was solved: `frames[i]` is the file's picture from second `start + i / fps`.
pub(crate) struct Filmed {
    pub(crate) solved: Solved,
    pub(crate) start: f64,
    pub(crate) fps: f64,
    pub(crate) seconds: f64,
    size: (usize, usize),
}

pub(crate) fn film(
    source: &Path,
    (width, height, fps): (u32, u32, f64),
    [from, to]: [f64; 2],
) -> Result<Filmed, String> {
    let begun = Instant::now();
    let size = small_size(width, height);
    let fps = if fps > 0.0 { fps.min(30.0) } else { 30.0 };
    let on = |second: f64| ((second + 0.0005) * fps).floor().max(0.0) as usize;
    let start = on(from) as f64 / fps;
    let seek = (start - 0.1 / fps).max(0.0);
    let frames = decode(source, seek, on(to) - on(from) + 1, fps, size)?;
    let mut spots = spot_follow::follow(&frames, size);
    let solved = solve(&spots, frames.len()).map_err(|why| {
        match why {
            Unsolved::OnlyTurns => "the camera turns but does not travel in this clip, so nothing tells how far things are. track {surface} or track {point} works here",
            Unsolved::FewSpots => "too little of the picture can be followed all the way (blur, a plain wall, a fast swing, or a cut). Track a calmer part: split the layer there",
            Unsolved::NoAgreement => "no one camera fits this clip: a cut, a zoom, a fast swing, or most of the picture moves by itself. Track a calmer part: split the layer there",
        }
        .to_string()
    })?;
    // What the camera comes back to later takes out what it drifted in between.
    let solved = match look_again(&frames, size, &mut spots, &solved) {
        0 => solved,
        _ => improve(&spots, &solved).unwrap_or(solved),
    };
    let seconds = round(begun.elapsed().as_secs_f64(), 1);
    Ok(Filmed {
        solved,
        start,
        fps,
        seconds,
        size,
    })
}

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn along(a: V3, by: f64, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] + by * b[i])
}

fn unit(a: V3) -> Option<V3> {
    let long = dot(a, a).sqrt();
    (long > 1e-9).then(|| a.map(|v| v / long))
}

/// Seven figures: far under a tenth of a pixel over a whole scene.
fn short(v: f64) -> f64 {
    format!("{v:.7e}").parse().unwrap_or(v)
}

/// The room of a solved clip as its layer shows it, one row for each of the scene's `times`. A
/// unit of its world is about a scene pixel at the distance most things are.
pub(crate) fn room(
    film: &Filmed,
    scene: &Scene,
    layer: &Layer,
    source: (f64, f64),
    times: &[f64],
    source_at: &dyn Fn(f64) -> f64,
) -> Option<CameraRoom> {
    let solved = &film.solved;
    let first = &solved.views[0];
    let mut depths: Vec<f64> = solved
        .points
        .iter()
        .flatten()
        .map(|p| first.sees(*p)[2])
        .collect();
    depths.sort_by(f64::total_cmp);
    let usual = depths.get(depths.len() / 2).copied().filter(|d| *d > 0.0)?;
    let wide = picture_on_scene(scene, layer, *times.first()?, source)?.0;
    let big = wide[0].hypot(wide[1]) * solved.focal / usual;
    let shape = film.size.0 as f64 / film.size.1 as f64;
    let rows = times.iter().map(|t| -> Option<CameraRow> {
        let frame = ((source_at(*t) - film.start + 0.0005) * film.fps)
            .floor()
            .max(0.0) as usize;
        let view = solved.views[frame.min(solved.views.len() - 1)];
        let [a, b, c, d, e, f] = picture_on_scene(scene, layer, *t, source)?.0;
        // A place of the camera to shares of the picture, and those to scene pixels.
        let (right, down) = (solved.focal, solved.focal * shape);
        let lens = [
            [a * right, c * down, (a + c) / 2.0 + e],
            [b * right, d * down, (b + d) / 2.0 + f],
            [0.0, 0.0, 1.0],
        ];
        let mut row = [0.0; 12];
        for i in 0..3 {
            for j in 0..3 {
                row[i * 4 + j] = short((0..3).map(|k| lens[i][k] * view.turn[k][j]).sum());
            }
            row[i * 4 + 3] = short(dot(lens[i], view.shift) * big);
        }
        Some(row)
    });
    let rows: Vec<CameraRow> = rows.collect::<Option<_>>()?;
    let points: Vec<V3> = solved
        .points
        .iter()
        .flatten()
        .map(|p| p.map(|v| short(v * big)))
        .collect();
    let middle = |row: usize, by: f64| {
        let all = solved.views.iter();
        unit(all.fold([0.0; 3], |sum, v| along(sum, by, v.turn[row])))
    };
    let up = upward(&points, middle(0, 1.0)?, middle(1, -1.0)?, usual * big);
    let some = points.len().div_ceil(MOST_POINTS).max(1);
    let points = points.into_iter().step_by(some).collect();
    Some(CameraRoom {
        rows,
        up: up.map(short),
        points,
    })
}

/// The way up. People hold a camera level from side to side, but may look down or up with it all
/// the time (a drone does). So the way up is the one, leaning only forward or back from the
/// camera's own, along which the most points lie at one height: the ground, or a floor.
fn upward(points: &[V3], right: V3, own: V3, usual: f64) -> V3 {
    let own = unit(along(own, -dot(own, right), right)).unwrap_or(own);
    let ahead = cross(own, right);
    let lean = |degrees: f64| {
        let (sin, cos) = degrees.to_radians().sin_cos();
        along(own.map(|v| v * cos), sin, ahead)
    };
    let level = |up: V3| -> usize {
        let mut heights: Vec<f64> = points.iter().map(|p| dot(*p, up)).collect();
        heights.sort_by(f64::total_cmp);
        let thick = 0.02 * usual;
        let reach = |i: usize| heights.partition_point(|h| *h < heights[i] + thick) - i;
        (0..heights.len()).map(reach).max().unwrap_or(0)
    };
    let tries = (-100..=100).map(|half| f64::from(half) / 2.0);
    let best = tries
        .map(|d| (level(lean(d)), d))
        .max_by(|a, b| a.0.cmp(&b.0).then(b.1.abs().total_cmp(&a.1.abs())));
    match best {
        Some((most, degrees)) if most * 6 > points.len() && most * 2 > level(own) * 3 => {
            lean(degrees)
        }
        _ => own,
    }
}

/// Where a place of the world shows, and how far away it is; None behind the camera.
fn shown(row: &CameraRow, p: V3) -> Option<([f64; 2], f64)> {
    let of = |i: usize| dot([row[i], row[i + 1], row[i + 2]], p) + row[i + 3];
    let far = of(8);
    (far > 1e-6).then(|| ([of(0) / far, of(4) / far], far))
}

/// The camera's own place, and the way through a scene pixel.
fn sight(row: &CameraRow, at: [f64; 2]) -> Option<(V3, V3)> {
    let m: [V3; 3] = std::array::from_fn(|i| [row[i * 4], row[i * 4 + 1], row[i * 4 + 2]]);
    let square = [cross(m[1], m[2]), cross(m[2], m[0]), cross(m[0], m[1])];
    let det = dot(m[0], square[0]);
    let back = |v: V3| -> V3 {
        std::array::from_fn(|i| (0..3).map(|k| square[k][i] * v[k]).sum::<f64>() / det)
    };
    (det.abs() > 1e-9).then(|| {
        (
            back([-row[3], -row[7], -row[11]]),
            back([at[0], at[1], 1.0]),
        )
    })
}

/// A picked spot of the filmed place: where it is, and the way its ground or wall faces.
struct Stand {
    at: V3,
    faces: V3,
}

/// Finds the ground or wall under a scene pixel from the solved spots around it.
fn stand(room: &CameraRoom, row: &CameraRow, at: [f64; 2]) -> Result<Stand, String> {
    let none = || {
        "nothing was followed near that spot, so its distance is unknown. Pick a spot with more detail (an edge, gravel, a crack)".to_string()
    };
    let mut near: Vec<(f64, V3)> = (room.points.iter())
        .filter_map(|p| shown(row, *p).map(|(q, _)| ((q[0] - at[0]).hypot(q[1] - at[1]), *p)))
        .collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    near.truncate(NEAREST);
    if near.len() < 4 {
        return Err(none());
    }
    let (eye, way) = sight(row, at).ok_or_else(none)?;
    let points: Vec<V3> = near.iter().map(|n| n.1).collect();
    // The plane through three of them that most of the others lie on.
    let depth = |p: V3| dot([row[8], row[9], row[10]], p) + row[11];
    let mut depths: Vec<f64> = points.iter().map(|p| depth(*p)).collect();
    depths.sort_by(f64::total_cmp);
    let usual = depths[depths.len() / 2];
    let mut best: Option<(f64, Stand)> = None;
    for i in 0..points.len() {
        for j in i + 1..points.len() {
            for k in j + 1..points.len() {
                let (a, b) = (
                    along(points[j], -1.0, points[i]),
                    along(points[k], -1.0, points[i]),
                );
                let Some(faces) = unit(cross(a, b)) else {
                    continue;
                };
                // Seen nearly from its edge, a plane says little about where the sight meets it.
                let slope = dot(faces, way) / dot(way, way).sqrt();
                if slope.abs() < 0.08 {
                    continue;
                }
                let far = dot(faces, along(points[i], -1.0, eye)) / dot(faces, way);
                let found = along(eye, far, way);
                if !(0.4 * depths[0]..=2.5 * depths[depths.len() - 1]).contains(&depth(found)) {
                    continue;
                }
                let off =
                    |p: &V3| (dot(faces, along(*p, -1.0, points[i])) / (0.02 * usual)).powi(2);
                let cost: f64 = points.iter().map(|p| off(p).min(1.0)).sum();
                if best.as_ref().is_none_or(|b| cost < b.0) {
                    let faces = if slope > 0.0 {
                        faces.map(|v| -v)
                    } else {
                        faces
                    };
                    best = Some((cost, Stand { at: found, faces }));
                }
            }
        }
    }
    best.map(|b| b.1).ok_or_else(none)
}

/// The three ways of a layer placed in the room: to its right, up, and toward the viewer.
fn ways(room: &CameraRoom, row: &CameraRow, stand: &Stand, lies: bool) -> Option<[V3; 3]> {
    let back = unit([-row[8], -row[9], -row[10]])?;
    if lies {
        // Its top points away from the viewer on ground, and up on a wall.
        let up = if dot(stand.faces, room.up).abs() > 0.7 {
            back.map(|v| -v)
        } else {
            room.up
        };
        let up = unit(along(up, -dot(up, stand.faces), stand.faces))?;
        return Some([cross(up, stand.faces), up, stand.faces]);
    }
    let toward = unit(along(back, -dot(back, room.up), room.up))?;
    Some([cross(room.up, toward), room.up, toward])
}

/// What `pin` was asked for on a camera track.
#[derive(Clone, Copy)]
pub(crate) struct Place {
    /// Shares of the source picture.
    spot: [f64; 2],
    /// Seconds into the scene.
    when: f64,
    lies: bool,
}

impl Place {
    /// Reads `spot`, `at` (a second of the scene) and `lies`.
    pub(crate) fn asked(op: &Value, track: &SceneTrack) -> Result<Self, String> {
        let name = &track.name;
        let spot = number_list(op, "spot", 2).ok_or_else(|| {
            format!("\"{name}\" is the camera of a shot: pin needs spot [x, y], in % of the source frame, where the layer stands (lies:true lays it flat on the ground or wall there).")
        })?;
        let when = op
            .get("at")
            .and_then(Value::as_f64)
            .unwrap_or(track.samples[0][0]);
        let lies = op.get("lies") == Some(&json!(true));
        Ok(Self {
            spot: [spot[0] / 100.0, spot[1] / 100.0],
            when,
            lies,
        })
    }

    /// What an earlier pin was asked for, so that a camera tracked again can place it again.
    pub(crate) fn kept(pin: &LayerPin) -> Option<Self> {
        let of = |key: &str| pin.extra.get(key);
        Some(Self {
            spot: serde_json::from_value(of("spot")?.clone()).ok()?,
            when: of("spotAt")?.as_f64()?,
            lies: of("lies") == Some(&json!(true)),
        })
    }
}

/// The pin that holds `layer` at `place` of the room `track` filmed.
pub(crate) fn pin_in_room(
    scene: &Scene,
    track: &SceneTrack,
    layer: &Layer,
    place: Place,
    offset: [f64; 2],
) -> Result<LayerPin, String> {
    let room = track.camera.as_ref().ok_or("this track has no camera")?;
    let clip = (scene.layers.iter())
        .find(|l| Some(&l.id) == track.layer_id.as_ref())
        .ok_or_else(|| format!("the clip of \"{}\" is gone; track it again.", track.name))?;
    let index = (track
        .samples
        .iter()
        .map(|s| (s[0] - place.when).abs())
        .enumerate())
    .min_by(|a, b| a.1.total_cmp(&b.1))
    .map_or(0, |(i, _)| i);
    let row = &room.rows[index];
    let picture =
        serde_json::from_value::<[f64; 2]>(track.extra.get("picture").cloned().unwrap_or_default())
            .map_err(|_| {
                format!(
                    "\"{}\" was made by another kino; track it again.",
                    track.name
                )
            })?;
    let shares = picture_on_scene(
        scene,
        clip,
        track.samples[index][0],
        (picture[0], picture[1]),
    )
    .ok_or("the clip has no size there")?;
    let at = shares.transform_point(place.spot[0], place.spot[1]);
    let stand = stand(room, row, [at.x, at.y]).map_err(|e| format!("pin: {e}."))?;
    let [right, up, toward] = ways(room, row, &stand, place.lies)
        .ok_or("pin: the camera looks straight along that spot; pick another.")?;
    // A pixel of the layer is a pixel of the scene where and when it was picked.
    let (_, far) = shown(row, stand.at).ok_or("pin: that spot is behind the camera.")?;
    let lens = dot(
        [row[0], row[1], row[2]],
        cross([row[4], row[5], row[6]], [row[8], row[9], row[10]]),
    );
    let pixel = far / lens.abs().sqrt();
    let script = layer.layer_type.as_str() == "script";
    // A standing layer has its foot on the spot; a lying one its middle.
    let lift = if place.lies || script {
        0.0
    } else {
        layer.height / 2.0
    };
    let mut start = along(stand.at, lift * pixel, up);
    if script {
        // Other layers are moved by their offset when they are drawn; this one's 0 moves here.
        start = along(start, offset[0] * pixel, right);
        start = along(start, -offset[1] * pixel, up);
    }
    let turned = |row: &CameraRow, way: V3| {
        [0, 4, 8].map(|i| pixel * dot([row[i], row[i + 1], row[i + 2]], way))
    };
    let middle = |row: &CameraRow| {
        [0, 4, 8].map(|i| dot([row[i], row[i + 1], row[i + 2]], start) + row[i + 3])
    };
    let surface = |row: &CameraRow| -> Surface {
        let (u, v, m) = (turned(row, right), turned(row, up).map(|v| -v), middle(row));
        // Behind the camera: a surface without size, which is not drawn.
        if m[2] <= 1e-6 {
            return [0.0; 8];
        }
        [u[0], v[0], m[0], u[1], v[1], m[1], u[2], v[2]].map(|n| short(n / m[2]))
    };
    let nearer = |row: &CameraRow| -> V3 {
        let far = middle(row)[2];
        let way = turned(row, toward);
        if far <= 1e-6 {
            [0.0; 3]
        } else {
            way.map(|n| short(n / far))
        }
    };
    let camera = |row: &CameraRow| -> CameraRow {
        let (x, y, z, m) = (
            turned(row, right),
            turned(row, up),
            turned(row, toward),
            middle(row),
        );
        std::array::from_fn(|i| short([x, y, z, m][i % 4][i / 4]))
    };
    let extra = [
        ("spot", json!(place.spot)),
        ("spotAt", json!(place.when)),
        ("lies", json!(place.lies)),
    ];
    Ok(LayerPin {
        track: track.name.clone(),
        offset,
        scale: false,
        base: None,
        path: track.samples.clone(),
        surface: (!script).then(|| room.rows.iter().map(surface).collect()),
        toward: (!script && !place.lies).then(|| room.rows.iter().map(nearer).collect()),
        camera: script.then(|| room.rows.iter().map(camera).collect()),
        fill: None,
        extra: extra.map(|(k, v)| (k.to_string(), v)).into(),
    })
}

/// The camera a pinned script layer draws with at scene second `t`: 16 numbers, column by column,
/// that take a place counted from the spot (x right, y up, z toward the viewer, in scene pixels)
/// to the clip space of the layer's box.
pub(crate) fn script_camera(layer: &Layer, t: f64) -> Option<[f64; 16]> {
    let pin = layer.pin.as_ref()?;
    let rows = pin.camera.as_ref()?;
    let after = pin.path.partition_point(|p| p[0] <= t + 0.0005);
    let row = rows.get(after.saturating_sub(1).min(rows.len() - 1))?;
    Some(clip_space(
        row,
        [layer.x, layer.y],
        [layer.width.max(1.0), layer.height.max(1.0)],
    ))
}

/// `row` as a camera matrix for a box of the scene. It sees from 10 scene pixels away to a
/// million, wherever the spot is: a camera may fly past the spot and still sees what is ahead.
fn clip_space(row: &CameraRow, [x, y]: [f64; 2], [w, h]: [f64; 2]) -> [f64; 16] {
    let pixel = dot([row[8], row[9], row[10]], [row[8], row[9], row[10]]).sqrt();
    let (near, far) = (10.0 * pixel, 1e6 * pixel);
    let mut out = [0.0; 16];
    for j in 0..4 {
        let (px, py, depth) = (row[j], row[4 + j], row[8 + j]);
        out[j * 4] = 2.0 * (px - x * depth) / w - depth;
        out[j * 4 + 1] = depth - 2.0 * (py - y * depth) / h;
        out[j * 4 + 2] = depth * (far + near) / (far - near);
        out[j * 4 + 3] = depth;
    }
    out[14] -= 2.0 * far * near / (far - near);
    out
}

/// The receipt: what came out, how sure it is, and what to do with it.
pub(crate) fn told(name: &str, film: &Filmed, frames: usize) -> String {
    let solved = &film.solved;
    let wide = (0.5 / solved.focal).atan().to_degrees() * 2.0;
    let off = solved.error * 1920.0;
    let mut note = format!(
        "track \"{name}\": the camera of {frames} frames, off by {} px at 1920 wide, a view {wide:.0} degrees wide, {} s; pin {{layer, to:\"{name}\", spot:[x, y]}} stands a layer at that spot (% of the source frame), lies:true lays it on the ground or wall there, and a pinned script layer gets frame.camera to draw 3D with",
        round(off, 2),
        film.seconds,
    );
    if solved.parallax < 2.0 {
        note.push_str("; the camera hardly travels, so distances are rough: keep things near the spots they stand on, and look at the first, middle and last second");
    }
    if off > 1.5 {
        note.push_str("; the fit is loose: look closely, or track a calmer part");
    }
    note
}

/// The receipt of a pin on a camera track.
pub(crate) fn stands(layer: &Layer, track: &str, place: Place) -> String {
    let name = &layer.name;
    let at = place.spot.map(|v| round(v * 100.0, 1));
    if layer.layer_type.as_str() == "script" {
        return format!(
            "pin: \"{name}\" draws with the camera of \"{track}\": in its code set camera.projectionMatrix.fromArray(frame.camera), leave the three.js camera at 0, and build at 0: x right, y up, z to the viewer, in scene pixels, foot on spot {at:?}. Give the layer the whole scene as its box"
        );
    }
    let how = if place.lies { "lies" } else { "stands" };
    format!(
        "pin: \"{name}\" {how} at {at:?} of the place \"{track}\" filmed; offset [dx, dy] and its own moves now run along it there. look at the first, middle and last second to see that it holds"
    )
}

/// The clip's file with everything `film` needs, owned, for another thread.
pub(crate) async fn film_file(
    file: PathBuf,
    video: (u32, u32, f64),
    range: [f64; 2],
) -> Result<Filmed, String> {
    if range[1] - range[0] > MAX_SECONDS {
        return Err(format!(
            "track camera: at most {MAX_SECONDS} s of the clip at a time, and this layer plays {} s: split it and track the part that carries something.",
            round(range[1] - range[0], 1)
        ));
    }
    tokio::task::spawn_blocking(move || film(&file, video, range))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("track camera: {e}."))
}

#[cfg(test)]
mod call_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_camera_that_flies_past_the_spot_still_sees_what_is_ahead() {
        // A scene pixel is 0.02 long in the room, the lens 1000 pixels; the spot is ahead,
        // beside the camera, and behind it.
        for away in [1000.0, 0.3, 0.0, -2000.0] {
            let p = 0.02;
            let row = [
                [1000.0 * p, 0.0, -960.0 * p, 960.0 * p * away],
                [0.0, -1000.0 * p, -540.0 * p, 540.0 * p * away],
                [0.0, 0.0, -p, p * away],
            ];
            let m = clip_space(
                &std::array::from_fn(|i| row[i / 4][i % 4]),
                [0.0, 0.0],
                [1920.0, 1080.0],
            );
            for ahead in [20.0, 500.0, 90_000.0] {
                let z = away - ahead;
                let of = |k: usize| m[8 + k] * z + m[12 + k];
                let seen = [0, 1, 2].map(|k| of(k) / of(3));
                assert!(
                    of(3) > 0.0 && seen.iter().all(|v| v.abs() < 1.0),
                    "{away}: {seen:?}"
                );
            }
        }
    }

    #[test]
    fn up_is_found_from_the_ground_when_the_camera_looks_down() {
        // The ground and a wall, as a camera sees them that looks 25 degrees down.
        let (sin, cos) = 25f64.to_radians().sin_cos();
        let seen = |x: f64, down: f64, far: f64| -> V3 {
            [x, down * cos - far * sin, down * sin + far * cos]
        };
        let place = |i: i32| {
            let (x, far) = (f64::from(i % 17) - 8.0, f64::from(i % 23) + 4.0);
            match i % 3 {
                0 => seen(x, 2.0, far),
                _ => seen(8.0, 2.0 - f64::from(i % 31) / 3.0, far),
            }
        };
        let points: Vec<V3> = (0..300).map(place).collect();
        let up = upward(&points, [1.0, 0.0, 0.0], [0.0, -1.0, 0.0], 12.0);
        let right = seen(0.0, -1.0, 0.0);
        assert!(dot(up, right) > 0.9995, "{up:?} is not {right:?}");
    }
}
