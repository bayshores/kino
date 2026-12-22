//! Layers as flat cards standing in a room: where each card is in scene space, which of them is
//! nearer the eye, and where one lands when it is laid on another as a shadow or a reflection.

use std::cmp::Ordering;

use crate::camera::{CameraState, camera_focal_distance, camera_view_matrix};
use crate::tilt::{Mat4, TiltState};

/// How far off a card's plane still counts as on it, as a share of the size of the one it is held
/// against: feet that sink a little into a floor do not put the figure under it.
const TOUCH: f64 = 0.02;

type Vec3 = [f64; 3];

fn sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn unit(a: Vec3) -> Vec3 {
    let long = dot(a, a).sqrt();
    if long < 1e-12 {
        [0.0; 3]
    } else {
        a.map(|v| v / long)
    }
}

fn through(m: &Mat4, x: f64, y: f64) -> Vec3 {
    let [x, y, z, _] = m.transform_vec4([x, y, 0.0, 1.0]);
    [x, y, z]
}

/// Turns a card about its own middle in scene space, where z grows away from the eye. Positive
/// `rotateX` tips the top away and positive `rotateY` the right side, as on a scene with no camera.
pub fn turn_in_room(tilt: &TiltState) -> Mat4 {
    let turn = |deg: f64| if deg.is_finite() { deg } else { 0.0 }.clamp(-90.0, 90.0);
    let (sx, cx) = turn(tilt.rotate_x).to_radians().sin_cos();
    let (sy, cy) = turn(tilt.rotate_y).to_radians().sin_cos();
    Mat4::from_rows([
        [cy, 0.0, -sy, 0.0],
        [sy * sx, cx, cy * sx, 0.0],
        [sy * cx, -sx, cy * cx, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
}

/// A layer's box in scene space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Card {
    /// From the layer's own pixels to the scene.
    pub model: Mat4,
    pub width: f64,
    pub height: f64,
}

impl Card {
    pub fn corners(&self) -> [Vec3; 4] {
        let (w, h) = (self.width, self.height);
        [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)].map(|(x, y)| through(&self.model, x, y))
    }

    pub fn middle(&self) -> Vec3 {
        through(&self.model, self.width * 0.5, self.height * 0.5)
    }

    /// Its own right and down as unit vectors of the scene, and the side of it that looks at `eye`.
    fn axes(&self, eye: Vec3) -> (Vec3, Vec3, Vec3) {
        let o = through(&self.model, 0.0, 0.0);
        let right = unit(sub(through(&self.model, 1.0, 0.0), o));
        let down = unit(sub(through(&self.model, 0.0, 1.0), o));
        let up = unit(cross(right, down));
        let up = if dot(up, sub(eye, o)) < 0.0 {
            up.map(|v| -v)
        } else {
            up
        };
        (right, down, up)
    }

    fn long(&self) -> f64 {
        let [a, b, c, _] = self.corners();
        let side = |p, q| dot(sub(p, q), sub(p, q)).sqrt();
        side(a, b).max(side(b, c)).max(1.0)
    }
}

/// Where the camera's eye is in scene space.
pub fn eye_of(cam: &CameraState, scene_w: f64, scene_h: f64) -> Vec3 {
    [
        scene_w * 0.5 + cam.x,
        scene_h * 0.5 + cam.y,
        cam.z - camera_focal_distance(scene_h, cam.fov_deg),
    ]
}

/// Pan, tilt and roll in degrees of a camera whose picture has `right` and `down` for its axes.
fn turned_to(right: Vec3, down: Vec3) -> [f64; 3] {
    let ahead = cross(right, down);
    let tilt = (-ahead[1]).clamp(-1.0, 1.0).asin();
    let pan = if ahead[0].hypot(ahead[2]) < 1e-9 {
        0.0
    } else {
        ahead[0].atan2(ahead[2])
    };
    let level = [pan.cos(), 0.0, -pan.sin()];
    let roll = dot(right, cross(ahead, level)).atan2(dot(right, level));
    [pan, tilt, roll].map(f64::to_degrees)
}

/// Pan, tilt and roll of a camera turned with `rotateX` and `rotateY` like a card: it looks
/// straight at a card that is turned the same.
pub fn camera_turn(tilt: &TiltState) -> [f64; 3] {
    let turn = turn_in_room(tilt);
    turned_to(through(&turn, 1.0, 0.0), through(&turn, 0.0, 1.0))
}

/// Pan and tilt, in degrees, of a camera that looks along `way`: the pan nearest to `pan_now`, and
/// that one itself when it looks straight up or down.
pub fn looking_along(way: Vec3, pan_now: f64) -> [f64; 2] {
    let level = way[0].hypot(way[2]);
    let tilt = (-way[1]).atan2(level).to_degrees();
    if level < 1e-6 * way[1].abs().max(1e-9) {
        return [pan_now, tilt];
    }
    let pan = way[0].atan2(way[2]).to_degrees();
    [pan - 360.0 * ((pan - pan_now) / 360.0).round(), tilt]
}

/// `cam` moved and turned until it looks straight at the card, from the side it is on now. At
/// `fill` 1 the card just covers the frame, or with `whole` just fits into it; at 0.5 it is half
/// as large.
pub fn face_on(
    cam: &CameraState,
    [scene_w, scene_h]: [f64; 2],
    card: &Card,
    whole: bool,
    fill: f64,
) -> CameraState {
    let eye = eye_of(cam, scene_w, scene_h);
    let at = |x: f64, y: f64| through(&card.model, x, y);
    let o = at(0.0, 0.0);
    let (across, along) = (sub(at(card.width, 0.0), o), sub(at(0.0, card.height), o));
    let (mut right, mut down) = (unit(across), unit(along));
    let middle = card.middle();
    if dot(cross(right, down), sub(middle, eye)) < 0.0 {
        // Its back, or a card drawn as in a mirror: the way round that is nearer upright.
        if right[0] >= down[1] {
            down = down.map(|v| -v);
        } else {
            right = right.map(|v| -v);
        }
    }
    let focal = camera_focal_distance(scene_h, cam.fov_deg);
    let long = |v: Vec3| dot(v, v).sqrt();
    let shares = [long(across) / scene_w, long(along) / scene_h];
    let share = if whole {
        shares[0].max(shares[1])
    } else {
        shares[0].min(shares[1])
    };
    let away = focal * share / fill.max(1e-3);
    let ahead = cross(right, down);
    let [pan, tilt, roll] = turned_to(right, down);
    // The short way round from where it looks now.
    let near = |to: f64, from: f64| to - 360.0 * ((to - from) / 360.0).round();
    CameraState {
        x: middle[0] - ahead[0] * away - scene_w * 0.5,
        y: middle[1] - ahead[1] * away - scene_h * 0.5,
        z: middle[2] - ahead[2] * away + focal,
        pan_deg: near(pan, cam.pan_deg),
        tilt_deg: tilt,
        roll_deg: near(roll, cam.roll_deg),
        ..*cam
    }
}

/// What the camera shows of a flat shape.
#[derive(Debug, Clone, PartialEq)]
pub struct Seen {
    /// The part in front of the eye, in screen pixels.
    pub outline: Vec<[f64; 2]>,
    /// How large its middle is drawn: 1 is its own size.
    pub scale: f64,
}

/// The shape's corners as the camera shows them; None when all of it is behind the eye.
pub fn seen_by(cam: &CameraState, scene_w: f64, scene_h: f64, corners: &[Vec3]) -> Option<Seen> {
    let view = camera_view_matrix(cam, scene_w, scene_h);
    let focal = camera_focal_distance(scene_h, cam.fov_deg);
    let near = focal * 0.02;
    let points: Vec<Vec3> = (corners.iter())
        .map(|[x, y, z]| {
            let [x, y, z, _] = view.transform_vec4([*x, *y, *z, 1.0]);
            [x, y, z]
        })
        .collect();
    let mut front: Vec<Vec3> = Vec::with_capacity(points.len() + 1);
    for (i, a) in points.iter().enumerate() {
        let b = points[(i + 1) % points.len()];
        if a[2] >= near {
            front.push(*a);
        }
        if (a[2] >= near) != (b[2] >= near) {
            let share = (near - a[2]) / (b[2] - a[2]);
            front.push([0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * share));
        }
    }
    let depth = front.iter().map(|p| p[2]).sum::<f64>() / front.len().max(1) as f64;
    (depth.is_finite() && depth >= near).then(|| Seen {
        outline: (front.iter())
            .map(|p| {
                let at = |v: f64, size: f64| size * 0.5 + v * focal / p[2];
                [at(p[0], scene_w), at(p[1], scene_h)]
            })
            .collect(),
        scale: focal / depth,
    })
}

/// Whether `a` is all on the eye's side of `b` (`Greater`), all behind it (`Less`), or neither.
fn side_of(a: &Card, b: &Card, eye: Vec3) -> Ordering {
    let (_, _, up) = b.axes(eye);
    let (o, slack) = (b.middle(), TOUCH * a.long());
    let heights = a.corners().map(|c| dot(up, sub(c, o)));
    let (low, high) = heights
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), v| {
            (l.min(*v), h.max(*v))
        });
    match (low >= -slack, high <= slack) {
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        _ => Ordering::Equal,
    }
}

/// Whether `a` hides `b` (`Greater`) or `b` hides `a` (`Less`) from the eye, or cannot be told.
fn nearer(a: &Card, b: &Card, eye: Vec3) -> Ordering {
    side_of(a, b, eye)
        .then_with(|| side_of(b, a, eye).reverse())
        .then_with(|| {
            // They cut through each other: the smaller one's middle decides.
            let (small, large, turned) = if a.long() <= b.long() {
                (a, b, false)
            } else {
                (b, a, true)
            };
            let (_, _, up) = large.axes(eye);
            let height = dot(up, sub(small.middle(), large.middle()));
            let order = if height.abs() < 1e-6 * large.long() {
                Ordering::Equal
            } else {
                height.total_cmp(&0.0)
            };
            if turned { order.reverse() } else { order }
        })
}

/// The order to draw cards in, farthest first. Cards that face the eye go by depth and then by the
/// order given; a turned one goes before all that stand on the eye's side of it, and those in its
/// own plane (a word on a wall) go by the order given.
pub fn paint_order(cards: &[Card], turned: &[bool], eye: Vec3) -> Vec<usize> {
    let mut deep: Vec<usize> = (0..cards.len()).collect();
    let z: Vec<f64> = cards.iter().map(|c| c.middle()[2]).collect();
    deep.sort_by(|&a, &b| z[b].total_cmp(&z[a]));
    if !turned.iter().any(|t| *t) {
        return deep;
    }
    let last = cards.len().saturating_sub(1);
    // What has to be drawn before each card, by its place in `deep`.
    let mut before: Vec<Vec<usize>> = vec![Vec::new(); cards.len()];
    let flat: Vec<usize> = (0..=last).filter(|&i| !turned[deep[i]]).collect();
    for pair in flat.windows(2) {
        before[pair[1]].push(pair[0]);
    }
    for i in (0..=last).filter(|&i| turned[deep[i]]) {
        for j in (0..=last).filter(|&j| j != i && (j > i || !turned[deep[j]])) {
            let order = nearer(&cards[deep[i]], &cards[deep[j]], eye);
            match order.then(deep[i].cmp(&deep[j])) {
                Ordering::Greater => before[i].push(j),
                Ordering::Less => before[j].push(i),
                Ordering::Equal => {}
            }
        }
    }
    let mut drawn = vec![false; cards.len()];
    let mut order = Vec::with_capacity(cards.len());
    while order.len() < cards.len() {
        let left = || (0..=last).filter(|&i| !drawn[i]);
        // Cards that each hide a part of the next have no right order: the deepest goes first.
        let next = left()
            .find(|&i| before[i].iter().all(|&j| drawn[j]))
            .or_else(|| left().next())
            .unwrap_or(last);
        drawn[next] = true;
        order.push(deep[next]);
    }
    order
}

/// How high above `ground` each point of `card` is: `[at its corner, more per pixel right, more per
/// pixel down]`, on the side of the ground that looks at the eye.
pub fn height_over(card: &Card, ground: &Card, eye: Vec3) -> [f64; 3] {
    let (_, _, up) = ground.axes(eye);
    let at = |x, y| dot(up, sub(through(&card.model, x, y), ground.middle()));
    let corner = at(0.0, 0.0);
    [corner, at(1.0, 0.0) - corner, at(0.0, 1.0) - corner]
}

/// `I + push * upᵀ` about a point of the ground: moves every point by `push` for each pixel it is
/// above it.
fn slide(ground: &Card, up: Vec3, push: Vec3) -> Mat4 {
    let off = -dot(up, ground.middle());
    let row = |i: usize| {
        let own = |j: usize| if i == j { 1.0 } else { 0.0 };
        [
            own(0) + push[i] * up[0],
            own(1) + push[i] * up[1],
            own(2) + push[i] * up[2],
            push[i] * off,
        ]
    };
    Mat4::from_rows([row(0), row(1), row(2), [0.0, 0.0, 0.0, 1.0]])
}

/// Lays the scene flat on `ground` the way light does that comes in aslant: for each pixel of
/// height a point lands `fall` pixels along the ground's own right and down.
pub fn laid_as_shadow(ground: &Card, eye: Vec3, fall: [f64; 2]) -> Mat4 {
    let (right, down, up) = ground.axes(eye);
    let push = std::array::from_fn(|i| fall[0] * right[i] + fall[1] * down[i] - up[i]);
    slide(ground, up, push)
}

/// Turns the scene over to the other side of `ground`, as a mirror shows it.
pub fn laid_as_mirror(ground: &Card, eye: Vec3) -> Mat4 {
    let (_, _, up) = ground.axes(eye);
    slide(ground, up, up.map(|v| -2.0 * v))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(x: f64, y: f64, z: f64, [width, height]: [f64; 2], rotate_x: f64) -> Card {
        let (cx, cy) = (x + width * 0.5, y + height * 0.5);
        let tilt = TiltState {
            rotate_x,
            ..TiltState::default()
        };
        Card {
            model: Mat4::translate(cx, cy, z)
                .multiply(turn_in_room(&tilt))
                .multiply(Mat4::translate(-width * 0.5, -height * 0.5, 0.0)),
            width,
            height,
        }
    }

    const EYE: Vec3 = [500.0, 300.0, -1000.0];

    #[test]
    fn a_camera_faces_a_card_however_it_is_turned() {
        let size = [1920.0, 1080.0];
        let cam = |x: f64, y: f64| CameraState {
            x,
            y,
            fov_deg: 40.0,
            ..CameraState::default()
        };
        let turned = |rotate_x: f64, rotate_y: f64| TiltState {
            rotate_x,
            rotate_y,
            ..TiltState::default()
        };
        for (rx, ry) in [
            (0.0, 0.0),
            (0.0, 50.0),
            (-30.0, -70.0),
            (35.0, 60.0),
            (90.0, 0.0),
        ] {
            let card = Card {
                model: Mat4::translate(700.0, 2000.0, 3000.0)
                    .multiply(turn_in_room(&turned(rx, ry)))
                    .multiply(Mat4::translate(-960.0, -540.0, 0.0)),
                width: 1920.0,
                height: 1080.0,
            };
            let there = face_on(&cam(0.0, 0.0), size, &card, false, 1.0);
            let seen = seen_by(&there, 1920.0, 1080.0, &card.corners()).expect("in front");
            for (got, want) in seen.outline.iter().zip([
                [0.0, 0.0],
                [1920.0, 0.0],
                [1920.0, 1080.0],
                [0.0, 1080.0],
            ]) {
                assert!(
                    (got[0] - want[0]).hypot(got[1] - want[1]) < 1e-6,
                    "{rx} {ry}: {seen:?}"
                );
            }
            let turn = camera_turn(&turned(rx, ry));
            let got = [there.pan_deg, there.tilt_deg, there.roll_deg];
            assert!(
                (0..3).all(|k| (turn[k] - got[k]).abs() < 1e-6),
                "{turn:?} {got:?}"
            );
        }
        // A ceiling is faced from under it, and a wide word at half the frame stays whole.
        let ceiling = card(0.0, -900.0, 2000.0, [1000.0, 200.0], 90.0);
        let there = face_on(&cam(0.0, 0.0), size, &ceiling, true, 0.5);
        assert!(
            there.tilt_deg > 89.9 && there.y > -540.0 - 900.0,
            "{there:?}"
        );
        let seen = seen_by(&there, 1920.0, 1080.0, &ceiling.corners()).expect("in front");
        let across = seen.outline.iter().map(|p| p[0]);
        let wide = across.clone().fold(f64::MIN, f64::max) - across.fold(f64::MAX, f64::min);
        assert!((wide - 960.0).abs() < 1e-6, "{seen:?}");
    }

    #[test]
    fn a_floor_is_seen_up_to_its_horizon_and_a_card_behind_the_eye_is_not() {
        let cam = CameraState {
            fov_deg: 60.0,
            ..CameraState::default()
        };
        let see = |card: Card| seen_by(&cam, 1920.0, 1080.0, &card.corners());
        // At z 0 a card is where it lies; twice as far off it is half as large.
        let focal = camera_focal_distance(1080.0, 60.0);
        let near = see(card(100.0, 200.0, 0.0, [300.0, 100.0], 0.0)).expect("in front");
        assert!((near.outline[0][0] - 100.0).abs() < 1e-6 && (near.scale - 1.0).abs() < 1e-9);
        let far = see(card(960.0, 540.0, focal, [300.0, 100.0], 0.0)).expect("in front");
        assert!((far.outline[2][0] - 1110.0).abs() < 1e-6, "{far:?}");
        // A floor under the eye that runs behind it: all of what shows is under the horizon.
        let floor = see(card(-3040.0, -3200.0, 2000.0, [8000.0, 8000.0], 90.0)).expect("in front");
        assert!(floor.outline.iter().all(|p| p[1] > 540.0), "{floor:?}");
        assert_eq!(see(card(0.0, 0.0, -2000.0, [300.0, 100.0], 0.0)), None);
    }

    #[test]
    fn a_floor_is_level_runs_away_from_the_eye_and_goes_under_what_stands_on_it() {
        // Its middle is at z 2000, so by middles alone the far figure would be drawn under it.
        let floor = card(-3500.0, -3200.0, 2000.0, [8000.0, 8000.0], 90.0);
        let [far, _, near, _] = floor.corners();
        assert!((far[1] - 800.0).abs() < 1e-6 && (near[1] - 800.0).abs() < 1e-6);
        assert!(far[2] > 5999.0 && near[2] < -1999.0, "the top tips away");

        let far_one = card(400.0, 600.0, 4000.0, [100.0, 203.0], 0.0);
        let near_one = card(400.0, 600.0, 0.0, [100.0, 200.0], 0.0);
        let sky = card(-5000.0, -5000.0, 7000.0, [11000.0, 9000.0], 0.0);
        let order = paint_order(
            &[near_one, far_one, floor, sky],
            &[false, false, true, false],
            EYE,
        );
        assert_eq!(order, [3, 2, 1, 0]);
    }

    #[test]
    fn a_shadow_lies_on_the_floor_and_a_mirror_turns_a_figure_over_at_its_feet() {
        let floor = card(-3500.0, -3200.0, 2000.0, [8000.0, 8000.0], 90.0);
        let figure = card(400.0, 600.0, 500.0, [100.0, 200.0], 0.0);
        let [at, right, down] = height_over(&figure, &floor, EYE);
        assert!((at - 200.0).abs() < 1e-6 && right.abs() < 1e-9 && (down + 1.0).abs() < 1e-9);

        let land = |m: &Mat4, y| through(&m.multiply(figure.model), 50.0, y);
        let shadow = laid_as_shadow(&floor, EYE, [0.5, -0.25]);
        let (feet, head) = (land(&shadow, 200.0), land(&shadow, 0.0));
        assert!(
            feet.iter()
                .zip([450.0, 800.0, 500.0])
                .all(|(a, b)| (a - b).abs() < 1e-6)
        );
        assert!(
            head.iter()
                .zip([550.0, 800.0, 550.0])
                .all(|(a, b)| (a - b).abs() < 1e-6)
        );

        let mirror = laid_as_mirror(&floor, EYE);
        assert!((land(&mirror, 200.0)[1] - 800.0).abs() < 1e-6);
        assert!((land(&mirror, 0.0)[1] - 1000.0).abs() < 1e-6);
    }
}
