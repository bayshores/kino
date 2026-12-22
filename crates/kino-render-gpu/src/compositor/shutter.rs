//! How far anything in the picture goes while the shutter is open, which says how many times a
//! frame is drawn.

use kino_geom::camera::{camera_focal_distance, camera_project_point, camera_view_matrix};

use super::worlds::is_world;
use super::*;

/// The reach a drawn place with `//! shutter` counts as, in scene pixels: what moves inside it is
/// only known to its program.
const DRAWN_REACH: f64 = 48.0;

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
    }
    fastest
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
fn place_reach((open, size): &Eye, (close, _): &Eye) -> f64 {
    let (Some(open), Some(close)) = (open, close) else {
        return 0.0;
    };
    let [w, h] = *size;
    let far = camera_focal_distance(h, open.fov_deg);
    let view = camera_view_matrix(open, w, h);
    let eye = [w * 0.5 + open.x, h * 0.5 + open.y, open.z - far];
    let row = |i: usize| [view.cols[0][i], view.cols[1][i], view.cols[2][i]];
    let [right, down, ahead] = [row(0), row(1), row(2)];
    let mut fastest: f64 = 0.0;
    for (u, v) in [
        (0.0, 0.0),
        (-0.4, -0.4),
        (0.4, -0.4),
        (-0.4, 0.4),
        (0.4, 0.4),
    ] {
        for deep in [0.7, 3.0] {
            let at: [f64; 3] = std::array::from_fn(|i| {
                eye[i] + (right[i] * u * w + down[i] * v * h + ahead[i] * far) * deep
            });
            if let Some(seen) = camera_project_point(close, w, h, at[0], at[1], at[2]) {
                fastest = fastest.max((seen.x - (0.5 + u) * w).hypot(seen.y - (0.5 + v) * h));
            }
        }
    }
    fastest
}
