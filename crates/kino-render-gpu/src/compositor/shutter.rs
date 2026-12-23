//! How far anything in the picture goes while the shutter is open, which says how many times a
//! frame is drawn.

use kino_geom::camera::{camera_focal_distance, camera_project_point, camera_view_matrix};

use super::worlds::is_world;
use super::*;

/// The reach a drawn place with `//! shutter` counts as, in scene pixels: what moves inside it is
/// only known to its program.
const DRAWN_REACH: f64 = 48.0;

/// How often the search for a cut halves the time that is left: to a 512th of a frame.
const CUT_SEARCH: usize = 8;

/// The scene at `at`, or as near to it as the shot that `base` is of still runs: up to the moment
/// something begins, ends, is shown or hidden, or jumps.
pub(super) fn until_cut(
    base: &RenderTree,
    at: f64,
    tree: impl Fn(f64) -> Result<RenderTree, RenderError>,
) -> Result<RenderTree, RenderError> {
    let shot = on_in(base);
    let end = tree(at)?;
    if same_shot(&shot, &end) {
        return Ok(end);
    }
    let mut last = None;
    let (mut same, mut other) = (base.time, at);
    for _ in 0..CUT_SEARCH {
        let middle = tree((same + other) * 0.5)?;
        if same_shot(&shot, &middle) {
            same = middle.time;
            last = Some(middle);
        } else {
            other = middle.time;
        }
    }
    Ok(last.unwrap_or_else(|| base.clone()))
}

/// What changes in a layer (or a camera) only by a cut or a jump.
#[derive(PartialEq)]
struct On<'a> {
    visible: bool,
    /// Its clip plays: a program may read a layer that does not show.
    plays: bool,
    steps: Option<&'a str>,
    effects: Vec<&'a str>,
    mask: Option<(&'a str, bool)>,
    /// The jumps of bent time behind it.
    jumps: usize,
}

fn on_in(tree: &RenderTree) -> HashMap<&str, On<'_>> {
    fn eye(camera: &RenderCamera) -> (&str, On<'_>) {
        let on = On {
            visible: true,
            plays: false,
            steps: camera.steps.as_deref(),
            effects: Vec::new(),
            mask: None,
            jumps: 0,
        };
        (&camera.id, on)
    }
    fn add<'a>(nodes: &'a [RenderNode], out: &mut HashMap<&'a str, On<'a>>) {
        for node in nodes {
            // Nobody sees a sound.
            if matches!(node.kind, RenderNodeKind::Audio) {
                continue;
            }
            let mask = node.mask.as_ref().map(|mask| &mask.mask_node);
            let on = On {
                visible: node.visible,
                plays: (node.media.as_ref()).is_some_and(|media| media.frame.visible),
                steps: node.steps(),
                effects: (node.effects.iter())
                    .map(|fx| fx.operation_id.as_str())
                    .collect(),
                mask: mask.map(|mask| (mask.id.as_str(), mask.visible)),
                jumps: node.bent.map_or(0, |bent| bent.jumps),
            };
            out.insert(&node.id, on);
            out.extend(node.lens.as_ref().map(eye));
            add(&node.children, out);
        }
    }
    let mut out = HashMap::new();
    add(&tree.nodes, &mut out);
    out.extend(tree.camera.as_ref().map(eye));
    out
}

fn same_shot(shot: &HashMap<&str, On<'_>>, tree: &RenderTree) -> bool {
    let now = on_in(tree);
    // A tree leaves out some layers that do not show.
    (shot.iter()).all(|(id, on)| now.get(id).map_or(!on.visible, |then| then == on))
        && (now.iter()).all(|(id, on)| shot.contains_key(id) || !on.visible)
}

/// The camera of a scene and the size of its frame.
type Eye = (Option<CameraState>, [f64; 2]);

/// How far (scene pixels) the fastest corner of any shown layer moves on the canvas between two
/// trees of the same scene, each seen through its camera. Layers are matched by id.
pub(crate) fn shutter_reach(open: &RenderTree, close: &RenderTree) -> f64 {
    let eye = |tree: &RenderTree| -> Eye {
        let camera = tree.camera.as_ref().map(|c| c.state);
        (camera, [tree.width.max(1.0), tree.height.max(1.0)])
    };
    let mut before = HashMap::new();
    index(&open.nodes, eye(open), &mut before);
    let mut after = HashMap::new();
    index(&close.nodes, eye(close), &mut after);
    let mut fastest: f64 = 0.0;
    for (id, (end, end_eye)) in &after {
        let Some((start, start_eye)) = before.get(id) else {
            continue;
        };
        if !(start.visible || end.visible) {
            continue;
        }
        if is_world(end) {
            fastest = fastest.max(place_reach(start_eye, end_eye));
            if (end.effects.iter())
                .filter_map(|fx| kino_program::check(&fx.program.as_ref()?.code).ok())
                .any(|header| header.light.shutter.max(header.open) > 0.0)
            {
                fastest = fastest.max(DRAWN_REACH);
            }
            continue;
        }
        for (a, b) in corners(start, start_eye)
            .into_iter()
            .zip(corners(end, end_eye))
        {
            if let (Some((x0, y0)), Some((x1, y1))) = (a, b) {
                let moved = (x1 - x0).hypot(y1 - y0);
                if moved.is_finite() {
                    fastest = fastest.max(moved);
                }
            }
        }
        fastest = fastest.max(inside_reach((start, start_eye), (end, end_eye)));
    }
    fastest
}

/// How far what a layer shows moves on the canvas, at points spread over the frame: the corners of
/// a floor may all lie outside it, or behind the eye, while its boards rush by.
fn inside_reach((start, open): (&RenderNode, &Eye), (end, close): (&RenderNode, &Eye)) -> f64 {
    let (Some(eye), Some(after)) = (Look::of(open), close.0) else {
        return 0.0;
    };
    if start.flat || end.flat || !start.visible || !end.visible {
        return 0.0;
    }
    let (from, to) = (start.card(), end.card());
    let [w, h] = open.1;
    let at = |v: [f64; 4]| -> [f64; 3] {
        let [x, y, z, _] = from.model.transform_vec4(v);
        [x, y, z]
    };
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let (across, along) = (at([1.0, 0.0, 0.0, 0.0]), at([0.0, 1.0, 0.0, 0.0]));
    let to_corner: [f64; 3] = {
        let corner = at([0.0, 0.0, 0.0, 1.0]);
        std::array::from_fn(|i| corner[i] - eye.at[i])
    };
    let up = [
        across[1] * along[2] - across[2] * along[1],
        across[2] * along[0] - across[0] * along[2],
        across[0] * along[1] - across[1] * along[0],
    ];
    let area = dot(up, up);
    let mut fastest: f64 = 0.0;
    for step in 0..25 {
        let part = |i: i32| f64::from(i - 2) * 0.24;
        let (u, v) = (part(step % 5), part(step / 5));
        let way = eye.way(u, v, w, h);
        // Where the line of sight meets the layer's plane, in the layer's own pixels.
        let far = dot(up, to_corner) / dot(up, way);
        if !(far > 0.02 && far.is_finite()) {
            continue;
        }
        let on: [f64; 3] = std::array::from_fn(|i| way[i] * far - to_corner[i]);
        let turned = |a: [f64; 3], b: [f64; 3]| {
            [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]
        };
        let x = dot(turned(on, along), up) / area;
        let y = dot(turned(across, on), up) / area;
        if !(0.0..=from.width).contains(&x) || !(0.0..=from.height).contains(&y) {
            continue;
        }
        let (x, y) = (x / from.width * to.width, y / from.height * to.height);
        let [x, y, z, _] = to.model.transform_vec4([x, y, 0.0, 1.0]);
        if let Some(seen) = camera_project_point(&after, w, h, x, y, z) {
            let moved = (seen.x - (0.5 + u) * w).hypot(seen.y - (0.5 + v) * h);
            if moved.is_finite() {
                fastest = fastest.max(moved.min(w + h));
            }
        }
    }
    fastest
}

/// Where an eye is and which way it looks.
struct Look {
    at: [f64; 3],
    right: [f64; 3],
    down: [f64; 3],
    ahead: [f64; 3],
    /// How far away a pixel of the scene is a pixel of the canvas.
    far: f64,
}

impl Look {
    fn of((camera, [w, h]): &Eye) -> Option<Self> {
        let camera = camera.as_ref()?;
        let far = camera_focal_distance(*h, camera.fov_deg);
        let view = camera_view_matrix(camera, *w, *h);
        let row = |i: usize| [view.cols[0][i], view.cols[1][i], view.cols[2][i]];
        Some(Self {
            at: [w * 0.5 + camera.x, h * 0.5 + camera.y, camera.z - far],
            right: row(0),
            down: row(1),
            ahead: row(2),
            far,
        })
    }

    /// From the eye to what it sees at a point of the canvas (`0, 0` is its middle).
    fn way(&self, u: f64, v: f64, w: f64, h: f64) -> [f64; 3] {
        std::array::from_fn(|i| {
            self.right[i] * u * w + self.down[i] * v * h + self.ahead[i] * self.far
        })
    }
}

fn index<'a>(nodes: &'a [RenderNode], eye: Eye, out: &mut HashMap<&'a str, (&'a RenderNode, Eye)>) {
    for node in nodes {
        out.insert(node.id.as_str(), (node, eye));
        // A nested scene is seen by its own camera.
        let own = node.lens.as_ref().map(|lens| {
            let size = [
                node.transform.width.max(1.0),
                node.transform.height.max(1.0),
            ];
            (Some(lens.state), size)
        });
        index(&node.children, own.unwrap_or(eye), out);
    }
}

/// Where the corners of a layer's box are on the canvas; nowhere behind the eye.
fn corners(node: &RenderNode, (camera, [w, h]): &Eye) -> [Option<(f64, f64)>; 4] {
    let t = &node.transform;
    let ways = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)];
    match camera.filter(|_| !node.flat) {
        None => ways.map(|(u, v)| {
            let at = (t.world_matrix).transform_point(t.width * u, t.height * v);
            Some((at.x, at.y))
        }),
        Some(camera) => {
            let card = node.card();
            ways.map(|(u, v)| {
                let at = [card.width * u, card.height * v, 0.0, 1.0];
                let [x, y, z, _] = card.model.transform_vec4(at);
                let seen = camera_project_point(&camera, *w, *h, x, y, z)?;
                // What passes close to the lens may land anywhere: it is out of the frame.
                let near = |at: f64, side: f64| at.clamp(-side, 2.0 * side);
                Some((near(seen.x, *w), near(seen.y, *h)))
            })
        }
    }
}

/// How far a drawn place moves on the canvas between two eyes: what is seen in the middle and near
/// the corners of the frame, close by and far away.
fn place_reach(open: &Eye, (close, _): &Eye) -> f64 {
    let (Some(eye), Some(close)) = (Look::of(open), close) else {
        return 0.0;
    };
    let [w, h] = open.1;
    let mut fastest: f64 = 0.0;
    for (u, v) in [
        (0.0, 0.0),
        (-0.4, -0.4),
        (0.4, -0.4),
        (-0.4, 0.4),
        (0.4, 0.4),
    ] {
        let way = eye.way(u, v, w, h);
        for deep in [0.7, 3.0] {
            let at: [f64; 3] = std::array::from_fn(|i| eye.at[i] + way[i] * deep);
            if let Some(seen) = camera_project_point(close, w, h, at[0], at[1], at[2]) {
                fastest = fastest.max((seen.x - (0.5 + u) * w).hypot(seen.y - (0.5 + v) * h));
            }
        }
    }
    fastest
}
