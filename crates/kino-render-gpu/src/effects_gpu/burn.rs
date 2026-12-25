//! Fire, smoke and explosions: what the catalog settings are in `burn_passes.wgsl`.

use kino_anim::EvaluatedEffect;

use super::{EffectUniforms, color4, num};
use crate::gpu_context::{GpuContext, RenderTarget};
use kino_schema::ColorSpace;

/// The first of the effects that `burn_passes.wgsl` draws; the others have higher numbers.
pub(crate) const EXPLOSION: f32 = 100.0;
/// An explosion plays through these seconds, stretched to how long the effect is.
const LIFE: f32 = 4.0;

/// The settings of `burn_passes.wgsl`, which draws fire, smoke and explosions.
pub(super) fn settings(u: &mut EffectUniforms, fx: &EvaluatedEffect) {
    let p = &fx.parameters;
    u.header[0] = match fx.effect.as_str() {
        "explosion" => EXPLOSION,
        "fire" => EXPLOSION + 1.0,
        _ => EXPLOSION + 2.0,
    };
    // Small enough that the noise keeps its detail.
    u.meta[2] = num(p, "seed", 1.0) % 97.0;
    u.p0 = [
        num(p, "strength", 1.0),
        num(p, "smoke", num(p, "thickness", 0.7)),
        num(p, "debris", num(p, "speed", 1.0)),
        num(p, "wind", 0.0),
    ];
    u.p1 = [
        num(p, "width", 0.5),
        num(p, "height", 1.0).max(0.05),
        num(p, "grow", 0.0),
        num(p, "fade", 0.0),
    ];
    // How long it lasts in all.
    u.p2[0] = (fx.time / fx.progress.max(1e-6)) as f32;
    // How much it lights what is around it.
    if fx.effect != "smoke" {
        u.p2[1] = num(p, "light", 1.0);
    }
    // The way to the light of the place: 0 behind the viewer, 90 on the right, half as high as far.
    let (side, front) = num(p, "lightFrom", -60.0).to_radians().sin_cos();
    // The last one is where the thing in front stands, when its shape does not end there.
    u.c2 = [
        side * 0.866,
        0.5,
        front * 0.866,
        num(p, "frontStands", 0.0) / 100.0,
    ];
    u.c0 = color4(p, "color", "#FF8A2A");
    u.c1 = match fx.effect.as_str() {
        "smoke" => u.c0,
        _ => color4(p, "smokeColor", "#211D1B"),
    };
}

/// Where a layer with fire is, and how it is seen.
#[derive(Clone, Copy)]
pub(crate) struct Place<'a> {
    /// Its box on the picture.
    pub(crate) mvp: &'a [[f32; 4]; 4],
    /// Whether the scene has a camera, which `mvp` then holds.
    pub(crate) in_3d: bool,
    /// The camera of the filmed place it stands in (`RenderTransform::room`).
    pub(crate) room: Option<&'a [f64; 12]>,
    pub(crate) side: [f64; 2],
    pub(crate) scene: [f32; 2],
    pub(crate) out: [u32; 2],
    /// Where the shot's horizon is, in parts of the picture's height from its top.
    pub(crate) horizon: Option<f64>,
}

/// The horizon an effect was told; 0 is none.
pub(crate) fn horizon(fx: &EvaluatedEffect) -> Option<f64> {
    let told = f64::from(num(&fx.parameters, "horizon", 0.0));
    (told != 0.0).then_some(told / 100.0)
}

/// The eye of a flat scene, in heights of the layer from its foot.
const EYE: [f64; 3] = [0.0, 0.16, 1.8];
/// How long the lens of a shot is taken to be, in widths of the picture: about 45 degrees wide.
const LENS: f64 = 1.25;

/// Stands the gas on the middle of its layer's bottom edge, as high as the layer is there. It has
/// depth, so the camera of a filmed place or of a 3D scene sees its other sides as it walks around.
/// In a flat scene, and on a flat thing that was followed, one eye looks straight at it.
///
/// The shader gets the eye and three columns that turn a pixel into the way it looks, all counted
/// in heights of the layer from its foot: x right, y up, z to the viewer.
pub(crate) fn stand(u: &mut EffectUniforms, place: Place) {
    let (width, high) = (place.side[0].max(1.0), place.side[1].max(1.0));
    let out = place.out.map(f64::from);
    // Three rows: pixels times how far it is, and how far it is.
    let camera: Option<[[f64; 4]; 3]> = if let Some(room) = place.room {
        let to_out = [
            out[0] / f64::from(place.scene[0].max(1.0)),
            out[1] / f64::from(place.scene[1].max(1.0)),
            1.0,
        ];
        Some(std::array::from_fn(|i| {
            let row = [0, 1, 2, 3].map(|k| room[i * 4 + k] * to_out[i]);
            [row[0] * high, row[1] * high, row[2] * high, row[3]]
        }))
    } else {
        let m = place.mvp.map(|column| column.map(f64::from));
        let seen = |column: [f64; 4]| {
            [
                (column[0] + column[3]) * 0.5 * out[0],
                (column[3] - column[1]) * 0.5 * out[1],
                column[3],
            ]
        };
        let (x, y, z) = (seen(m[0]), seen(m[1]), seen(m[2]));
        let foot = seen(std::array::from_fn(|i| m[0][i] * 0.5 + m[1][i] + m[3][i]));
        if place.in_3d {
            Some(std::array::from_fn(|i| {
                [x[i] / width * high, -y[i], z[i] * high, foot[i]]
            }))
        } else {
            let seen_from = place.horizon.map(|h| (h * out[1], LENS * out[0]));
            faced(x, y, foot, high / width, seen_from)
        }
    };
    u.p3 = [0.0; 4];
    let Some((eye, way)) = camera.and_then(sight) else {
        return;
    };
    let column = |i: usize, last: f64| [way[0][i], way[1][i], way[2][i], last].map(|v| v as f32);
    u.lut_domain_min = column(0, eye[0]);
    u.lut_domain_max = column(1, eye[1]);
    u.box_uv = column(2, eye[2]);
    u.p3 = [(width / high) as f32, 1.0, 0.0, 0.0];
}

/// A camera that sees a flat box straight on: `x` and `y` run along its sides, `foot` is the middle
/// of its bottom edge, all in pixels times how far they are. `seen_from` is the row of the shot's
/// horizon and the length of its lens: the lower the foot is under the horizon, the higher the eye.
fn faced(
    x: [f64; 3],
    y: [f64; 3],
    foot: [f64; 3],
    shape: f64,
    seen_from: Option<(f64, f64)>,
) -> Option<[[f64; 4]; 3]> {
    if foot[2] <= 1e-6 {
        return None;
    }
    let at = [foot[0] / foot[2], foot[1] / foot[2]];
    // How far a step along each side goes on the picture, at the foot.
    let step = |v: [f64; 3]| [0, 1].map(|i| (v[i] - at[i] * v[2]) / foot[2]);
    let (right, down) = (step(x), step(y));
    let leans = x[2].abs() + y[2].abs() > 1e-6;
    let long = |v: [f64; 2]| v[0].hypot(v[1]);
    let mut high = long(down);
    if leans {
        // Seen from the side it is narrow, from above it is low: the larger is its true size.
        high = high.max(long(right) * shape);
    }
    let up = down.map(|v| -v / long(down).max(1e-9));
    // Its own right, a quarter turn from up; a mirrored box is mirrored gas.
    let turn = if right[0] * -up[1] + right[1] * up[0] < 0.0 {
        -1.0
    } else {
        1.0
    };
    let along = [-up[1] * turn, up[0] * turn];
    let [_, ey, ez] = match seen_from.filter(|_| !leans) {
        Some((horizon, lens)) => [
            0.0,
            (at[1] - horizon) / high.max(1e-6),
            lens / high.max(1e-6),
        ],
        None => EYE,
    };
    let mut rows = [[0.0; 4]; 3];
    for i in 0..2 {
        // The point straight ahead of the eye stays where it is however far away.
        let ahead = at[i] + up[i] * high * ey;
        rows[i] = [
            along[i] * high * ez,
            up[i] * high * ez,
            -ahead,
            ahead * ez - up[i] * high * ez * ey,
        ];
    }
    rows[2] = [0.0, 0.0, -1.0, ez];
    Some(rows)
}

/// Where the eye of a camera is, and the rows that turn a pixel into the way it looks.
fn sight(camera: [[f64; 4]; 3]) -> Option<([f64; 3], [[f64; 3]; 3])> {
    let mut m = camera.map(|r| [r[0], r[1], r[2]]);
    let cross = |a: [f64; 3], b: [f64; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let of = |m: &[[f64; 3]; 3]| {
        let square = [cross(m[1], m[2]), cross(m[2], m[0]), cross(m[0], m[1])];
        let det = (0..3).map(|i| m[0][i] * square[0][i]).sum::<f64>();
        (square, det)
    };
    let (_, det) = of(&m);
    if det < 0.0 {
        // z counts away from the viewer there.
        m = m.map(|[x, y, z]| [x, y, -z]);
    }
    let (square, det) = of(&m);
    let size: f64 = m
        .iter()
        .map(|r| r.iter().map(|v| v * v).sum::<f64>().sqrt())
        .product();
    if !det.is_finite() || det <= 1e-9 * size {
        return None;
    }
    let way: [[f64; 3]; 3] = std::array::from_fn(|i| std::array::from_fn(|k| square[k][i] / det));
    let eye = way.map(|row| -(0..3).map(|k| row[k] * camera[k][3]).sum::<f64>());
    Some((eye, way))
}

/// Draws it over the first of `pictures`. The second is what is under the layer, the third any
/// picture with depth, for fire that has no gas of its own, the fourth what stands in front of it
/// (when `p3.w` says so). `whose` names the effect.
pub(crate) fn draw(
    ctx: &GpuContext,
    enc: &mut wgpu::CommandEncoder,
    u: &EffectUniforms,
    whose: &str,
    [src, behind, solid, front]: [&wgpu::TextureView; 4],
    (to, space): (&RenderTarget, ColorSpace),
) {
    use wgpu::BindingResource::{Sampler, TextureView};
    let mut u = *u;
    let mut gases = ctx.gases.lock().unwrap_or_else(|e| e.into_inner());
    let [now, before, lit] = if u.header[0] == EXPLOSION {
        let seconds = u.header[3].clamp(0.0, 1.0) * LIFE;
        let gas = gases.of(&ctx.device, whose);
        let seen = gas.at(
            (&ctx.device, &ctx.queue),
            enc,
            (u.meta[2] as u32, u.c2),
            seconds,
        );
        u.p3[2] = seen.share;
        [seen.gas, seen.before, seen.lit]
    } else {
        [solid; 3]
    };
    let settings = wgpu::util::DeviceExt::create_buffer_init(
        &ctx.device,
        &wgpu::util::BufferInitDescriptor {
            label: Some("burn"),
            contents: bytemuck::bytes_of(&u),
            usage: wgpu::BufferUsages::UNIFORM,
        },
    );
    let pipe = ctx.burn_pipe(space);
    let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
    let bind = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("burn"),
        layout: &pipe.get_bind_group_layout(0),
        entries: &[
            entry(0, settings.as_entire_binding()),
            entry(1, TextureView(src)),
            entry(2, TextureView(behind)),
            entry(4, Sampler(&ctx.linear_sampler)),
            entry(5, TextureView(now)),
            entry(6, TextureView(before)),
            entry(7, TextureView(lit)),
            entry(8, TextureView(front)),
        ],
    });
    crate::program_gpu::draw_full(enc, pipe, &bind, &to.view, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The eye and the way a pixel looks, as the shader works them out.
    fn looks(u: &EffectUniforms, at: [f32; 2]) -> ([f32; 3], [f32; 3]) {
        let [x, y, one] = [u.lut_domain_min, u.lut_domain_max, u.box_uv];
        let way = std::array::from_fn(|i| x[i] * at[0] + y[i] * at[1] + one[i]);
        ([x[3], y[3], one[3]], way)
    }

    #[test]
    fn a_camera_that_walked_around_sees_the_side_and_a_flat_scene_the_front() {
        // It stands 800 pixels to the right of the foot and 200 above, and looks level to the left;
        // the lens is 1000 pixels and the picture 640 by 480.
        let room = [
            -320.0, 0.0, -1000.0, 256_000.0, //
            -240.0, -1000.0, 0.0, 392_000.0, //
            -1.0, 0.0, 0.0, 800.0,
        ];
        let place = Place {
            mvp: &[[0.0; 4]; 4],
            in_3d: false,
            room: Some(&room),
            side: [400.0, 400.0],
            scene: [640.0, 480.0],
            out: [1280, 960],
            horizon: None,
        };
        let mut u = EffectUniforms::default();
        stand(&mut u, place);
        let (eye, way) = looks(&u, [640.0, 480.0]);
        let close = |a: [f32; 3], b: [f32; 3]| (0..3).all(|i| (a[i] - b[i]).abs() < 1e-3);
        assert!(close(eye, [2.0, 0.5, 0.0]), "{eye:?}");
        assert!(
            way[0] < 0.0 && way[1].abs() + way[2].abs() < 1e-4 * -way[0],
            "{way:?}"
        );
        // A box 200 wide and 100 high in the middle of the same picture.
        let mvp = [
            [0.625, 0.0, 0.0, 0.0],
            [0.0, -0.416_667, 0.0, 0.0],
            [0.0; 4],
            [-0.3125, 0.208_333, 0.0, 1.0],
        ];
        let flat = Place {
            mvp: &mvp,
            room: None,
            side: [200.0, 100.0],
            ..place
        };
        stand(&mut u, flat);
        // Its top right corner is one height to the right of the foot, and one up.
        let (eye, way) = looks(&u, [840.0, 380.0]);
        let there = std::array::from_fn(|i| eye[i] - way[i] / way[2] * eye[2]);
        assert!(close(there, [1.0, 1.0, 0.0]), "{there:?}");
        // Filmed from higher up it is as large and in the same place, and is looked down on.
        let from_above = Place {
            horizon: Some(0.25),
            ..flat
        };
        stand(&mut u, from_above);
        let (high, way) = looks(&u, [840.0, 380.0]);
        let there = std::array::from_fn(|i| high[i] - way[i] / way[2] * high[2]);
        assert!(close(there, [1.0, 1.0, 0.0]), "{there:?}");
        assert!((high[1] - (580.0 - 240.0) / 200.0).abs() < 1e-3, "{high:?}");
        let (_, level) = looks(&u, [640.0, 240.0]);
        assert!(level[1].abs() < 1e-4, "{level:?}");
    }
}
