//! A pinned layer on a surface that a shot shows, and how the camera of a filmed place sees it.

use kino_geom::surface::lay_on_surface;
use kino_geom::tilt::DEFAULT_PERSPECTIVE;
use kino_geom::{LayerTransform, TiltState, layer_matrix};
use kino_schema::Layer;

/// Lays the layer on the surface its pin follows: its middle on the surface's middle plus the
/// pin's offset and however far its own moves took it. Out of sight behind the eye it is hidden.
pub(crate) fn lay_on_pinned_surface(
    evaluated: &mut Layer,
    saved_layer: &Layer,
    rows: &[[f64; 8]],
    t: f64,
) {
    let Some(pin) = &saved_layer.pin else {
        return;
    };
    let Some(surface) = between(&pin.path, rows, t) else {
        return;
    };
    if let Some([w, h]) = pin.fill {
        evaluated.scale_x *= w / saved_layer.width.max(1.0);
        evaluated.scale_y *= h / saved_layer.height.max(1.0);
    }
    let own = TiltState {
        rotate_x: evaluated.rotate_x.unwrap_or(0.0),
        rotate_y: evaluated.rotate_y.unwrap_or(0.0),
        perspective: evaluated.perspective.unwrap_or(DEFAULT_PERSPECTIVE),
    };
    let on_page = LayerTransform {
        x: evaluated.x,
        y: evaluated.y,
        width: evaluated.width,
        height: evaluated.height,
        rotation: evaluated.rotation,
        scale_x: evaluated.scale_x,
        scale_y: evaluated.scale_y,
        skew_x: evaluated.skew_x,
        skew_y: evaluated.skew_y.unwrap_or(0.0),
        anchor: evaluated.anchor,
    };
    let middle = layer_matrix(&on_page).transform_point(on_page.width / 2.0, on_page.height / 2.0);
    let place = (
        middle.x - (saved_layer.x + saved_layer.width / 2.0) + pin.offset[0],
        middle.y - (saved_layer.y + saved_layer.height / 2.0) + pin.offset[1],
    );
    let room = (pin.toward.as_ref())
        .and_then(|rows| between(&pin.path, rows, t))
        .and_then(|toward| room_seen(&surface, toward, &on_page, place));
    if let Some(room) = room {
        (evaluated.extra).insert(ROOM.to_string(), serde_json::json!(room));
    }
    let Some((flat, tilt)) = lay_on_surface(&surface, &on_page, &own, place) else {
        // Seen from its edge a flat layer is gone. Gas is as thick as it is wide.
        evaluated.visible &= room.is_some() && evaluated.animations.iter().any(is_gas);
        return;
    };
    (evaluated.x, evaluated.y) = (flat.x, flat.y);
    evaluated.rotation = flat.rotation;
    (evaluated.scale_x, evaluated.scale_y) = (flat.scale_x, flat.scale_y);
    (evaluated.skew_x, evaluated.skew_y) = (flat.skew_x, None);
    evaluated.anchor = None;
    evaluated.rotate_x = Some(tilt.rotate_x);
    evaluated.rotate_y = Some(tilt.rotate_y);
    evaluated.perspective = Some(tilt.perspective);
}

/// Where `lay_on_pinned_surface` leaves how the camera of the place sees the layer.
const ROOM: &str = "seenInRoom";

/// What `RenderTransform::room` holds.
pub(crate) fn room_of(evaluated: &Layer) -> Option<[f64; 12]> {
    serde_json::from_value(evaluated.extra.get(ROOM)?.clone()).ok()
}

fn is_gas(animation: &kino_schema::Animation) -> bool {
    matches!(animation, kino_schema::Animation::Effect(e)
        if matches!(e.effect.as_str(), "explosion" | "fire" | "smoke"))
}

/// `surface` and the way `toward` the viewer as a camera, counted from the foot of a layer whose
/// middle is at `place`. None behind the eye.
fn room_seen(
    surface: &[f64; 8],
    toward: [f64; 3],
    layer: &LayerTransform,
    (x, y): (f64, f64),
) -> Option<[f64; 12]> {
    let size = layer.scale_y.abs();
    let y = y + layer.height * size / 2.0;
    let rows = [
        [surface[0], surface[1], surface[2]],
        [surface[3], surface[4], surface[5]],
        [surface[6], surface[7], 1.0],
    ];
    let mut out = [0.0; 12];
    for (i, [right, down, middle]) in rows.into_iter().enumerate() {
        out[i * 4] = right * size;
        out[i * 4 + 1] = -down * size;
        out[i * 4 + 2] = toward[i] * size;
        out[i * 4 + 3] = right * x + down * y + middle;
    }
    (surface.iter().any(|v| *v != 0.0) && size > 0.0).then_some(out)
}

/// The row at `t`, straight between the rows beside it.
fn between<const N: usize>(path: &[[f64; 6]], rows: &[[f64; N]], t: f64) -> Option<[f64; N]> {
    let after = path.partition_point(|p| p[0] <= t).min(rows.len());
    let (a, b) = (after.saturating_sub(1), after.min(rows.len().max(1) - 1));
    let (from, to) = (rows.get(a)?, rows.get(b)?);
    let long = path.get(b)?[0] - path.get(a)?[0];
    let share = if long > 0.0 {
        ((t - path[a][0]) / long).clamp(0.0, 1.0)
    } else {
        0.0
    };
    Some(std::array::from_fn(|i| from[i] + (to[i] - from[i]) * share))
}
