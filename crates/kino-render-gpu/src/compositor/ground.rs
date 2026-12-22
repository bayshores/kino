//! A room with a camera in it: which layers are drawn first, and what each one leaves on the layer
//! it stands on (`stand`): its shadow and its reflection. Both are the layer itself drawn once more
//! with the room laid flat on the ground, or turned over at it.

use kino_geom::camera::{CAMERA_MOST_BLUR_PX, camera_lens, camera_view_matrix};
use kino_geom::paint::{Rgba, parse_css_color};
use kino_geom::room::{Card, eye_of, height_over, laid_as_mirror, laid_as_shadow, paint_order};
use kino_schema::StandSpec;

use super::*;
use crate::ground_gpu::{GroundPasses, GroundUniforms};
use crate::lut::srgb_to_linear;

/// Weaker than this a shadow or a reflection cannot be seen.
const LEAST: f64 = 0.002;

pub(super) fn passes<'s>(p: &'s mut NodePassCtx<'_>) -> &'s mut GroundPasses {
    let device = &p.ctx.device;
    programs::store(p)
        .ground
        .get_or_insert_with(|| GroundPasses::new(device))
}

/// Where the eye is. In a mirror the room is seen from the other side of the glass.
fn eye(p: &NodePassCtx<'_>, cam: &CameraState) -> [f64; 3] {
    let [x, y, z] = eye_of(cam, f64::from(p.scene_w), f64::from(p.scene_h));
    let Some(laid) = &cam.laid else {
        return [x, y, z];
    };
    let [x, y, z, _] = laid.transform_vec4([x, y, z, 1.0]);
    [x, y, z]
}

/// The order to draw siblings in, the farthest first. A layer the camera leaves alone keeps its
/// place in the list, and those before it stay under it.
pub(super) fn order_of(p: &NodePassCtx<'_>, nodes: &[RenderNode]) -> Vec<usize> {
    let Some(cam) = &p.camera else {
        return (0..nodes.len()).collect();
    };
    let eye = eye(p, cam);
    let mut order = Vec::with_capacity(nodes.len());
    let mut start = 0;
    let worlds: Vec<bool> = nodes.iter().map(worlds::is_world).collect();
    for run in nodes.split_inclusive(|n| n.flat) {
        // Everything else in the run stands in its drawn place.
        order.extend((0..run.len()).map(|i| start + i).filter(|&i| worlds[i]));
        let seen: Vec<usize> = (0..run.len())
            .filter(|&i| {
                let kind = run[i].layer_type;
                !run[i].flat
                    && !worlds[start + i]
                    && !matches!(kind, LayerType::Camera | LayerType::Audio)
            })
            .collect();
        let cards: Vec<Card> = seen.iter().map(|&i| run[i].card()).collect();
        let turned: Vec<bool> = seen.iter().map(|&i| run[i].transform.has_tilt).collect();
        let sorted = paint_order(&cards, &turned, eye);
        order.extend(sorted.into_iter().map(|i| start + seen[i]));
        if run.last().is_some_and(|n| n.flat) && !worlds[start + run.len() - 1] {
            order.push(start + run.len() - 1);
        }
        start += run.len();
    }
    order
}

/// Whether `node` leaves something on `ground` in this pass. What is itself a shadow or a
/// reflection leaves none.
pub(super) fn stands_on(p: &NodePassCtx<'_>, node: &RenderNode, ground: &RenderNode) -> bool {
    node.stand.as_ref().is_some_and(|stand| {
        stand.on == ground.id && (stand.shadow > LEAST || stand.mirror > LEAST)
    }) && node.id != ground.id
        && node.visible
        && node.opacity > 0.0
        && !node.flat
        && !ground.flat
        && ground.visible
        && ground.opacity > 0.0
        && p.camera.is_some_and(|cam| cam.laid.is_none())
}

type Rows = [[f64; 3]; 3];

/// From a card's own pixels to the canvas (0..1, times how far away it is), and back. `None` when
/// the camera sees it edge-on.
fn seen_through(p: &NodePassCtx<'_>, cam: &CameraState, card: &Card) -> Option<(Rows, Rows)> {
    let view = camera_view_projection(cam, f64::from(p.scene_w), f64::from(p.scene_h));
    let m = view.multiply(card.model);
    let column = |v: [f64; 4]| {
        let [x, y, _, w] = m.transform_vec4(v);
        [(x + w) * 0.5, (w - y) * 0.5, w]
    };
    let (u, v, o) = (
        column([1.0, 0.0, 0.0, 0.0]),
        column([0.0, 1.0, 0.0, 0.0]),
        column([0.0, 0.0, 0.0, 1.0]),
    );
    let cross = |a: [f64; 3], b: [f64; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let long = |a: [f64; 3]| a.iter().map(|x| x * x).sum::<f64>().sqrt();
    let back = [cross(v, o), cross(o, u), cross(u, v)];
    let area = (0..3).map(|i| u[i] * back[0][i]).sum::<f64>();
    if !area.is_finite() || area.abs() <= 1e-9 * long(u) * long(v) * long(o) {
        return None;
    }
    let to = std::array::from_fn(|row| [u[row], v[row], o[row]]);
    Some((to, back.map(|row| row.map(|x| x / area))))
}

fn columns(rows: &Rows) -> [[f32; 4]; 3] {
    std::array::from_fn(|col| {
        std::array::from_fn(|row| if row < 3 { rows[row][col] as f32 } else { 0.0 })
    })
}

/// A number that changes evenly over a card (`[at its corner, per pixel right, per pixel down]`),
/// as the canvas shows it: one dot product over another.
fn over_canvas(back: &Rows, [corner, right, down]: [f64; 3]) -> ([f32; 4], [f32; 4]) {
    let top = |i: usize| (right * back[0][i] + down * back[1][i] + corner * back[2][i]) as f32;
    let under = |i: usize| back[2][i] as f32;
    (
        [top(0), top(1), top(2), 0.0],
        [under(0), under(1), under(2), 0.0],
    )
}

fn canvas_size(p: &NodePassCtx<'_>, card: &Card) -> [f32; 4] {
    [
        p.out_w as f32,
        p.out_h as f32,
        card.width as f32,
        card.height as f32,
    ]
}

/// How the lens blurs each point of the layer's plane, or `None` when all of it is sharp.
pub(super) fn lens_on(p: &NodePassCtx<'_>, node: &RenderNode) -> Option<GroundUniforms> {
    let cam = p.camera.as_ref()?;
    let lens = camera_lens(cam, f64::from(p.scene_h))?;
    if dof_blur_for_node(p, node) <= 0.01 {
        return None;
    }
    let card = node.card();
    let (to_canvas, to_card) = seen_through(p, cam, &card)?;
    let ahead = camera_view_matrix(cam, f64::from(p.scene_w), f64::from(p.scene_h));
    let ahead = ahead.multiply(card.model);
    let depth = |x, y| ahead.transform_vec4([x, y, 0.0, 1.0])[2];
    let corner = depth(0.0, 0.0);
    let (top, under) = over_canvas(
        &to_card,
        [corner, depth(1.0, 0.0) - corner, depth(0.0, 1.0) - corner],
    );
    let px = p.raster_scale;
    Some(GroundUniforms {
        to_canvas: columns(&to_canvas),
        to_card: columns(&to_card),
        top,
        under,
        size: canvas_size(p, &card),
        lens: [
            lens.focus as f32,
            lens.spread as f32 * px,
            CAMERA_MOST_BLUR_PX as f32 * px,
            lens.nearest as f32,
        ],
        ..GroundUniforms::default()
    })
}

/// Nothing of the layer itself shows: it only catches what stands on it, over whatever is behind.
fn only_catches(node: &RenderNode) -> bool {
    matches!(node.kind, RenderNodeKind::Rectangle { .. })
        && !node.fill_enabled
        && node.stroke_width <= 0.0
        && node.strokes.is_empty()
        && node.procedural.is_none()
        && node.effects.is_empty()
}

/// Draws a layer with the shadows and then the reflections of what stands on it.
pub(super) fn draw(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    ground: &RenderNode,
    standing: &[&RenderNode],
    dest: &RenderTarget,
    clip: ClipRegion,
) -> Result<(), RenderError> {
    let glass = |m: &LayerMaterialSpec| m.kind == LayerMaterialKind::Glass;
    let onto_dest = only_catches(ground)
        || ground.background_blur.as_ref().is_some_and(|b| b.enabled)
        || ground.glass.as_ref().is_some_and(|g| g.enabled)
        || ground.material.as_ref().is_some_and(glass)
        || programs::change_on(ground).is_some()
        || programs::reads_behind(p, ground);
    if onto_dest {
        render_node_into(p, enc, ground, dest, clip)?;
        return leave_on(p, enc, ground, standing, dest, (clip, true));
    }
    let mut own = ground.clone();
    own.opacity = 1.0;
    own.blend_mode = "normal".to_string();
    own.reveal = None;
    let alone = clear_target(p, enc, "kino-ground");
    render_node_into(p, enc, &own, &alone, ClipRegion::default())?;
    let whole = ClipRegion::default();
    leave_on(p, enc, ground, standing, &alone, (whole, false))?;
    composite_quad(
        p.ctx,
        enc,
        &alone.view,
        dest,
        &p.pool.alt,
        fullscreen_quad_mvp(),
        ground.opacity as f32,
        &ground.blend_mode,
        ground.reveal.as_ref(),
        clip,
        true,
        false,
        p.color_space,
        p.out_w,
        p.out_h,
    );
    Ok(())
}

fn clear_target(p: &NodePassCtx<'_>, enc: &mut wgpu::CommandEncoder, label: &str) -> RenderTarget {
    let made = RenderTarget::new(&p.ctx.device, p.out_w, p.out_h, p.pool.format, label);
    clear_rt(enc, &made);
    made
}

/// Lays the shadows and reflections over `surface`, no farther than it is covered. `in_box`: and no
/// farther than the ground's own box, because `surface` holds more than the ground.
fn leave_on(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    ground: &RenderNode,
    standing: &[&RenderNode],
    surface: &RenderTarget,
    (clip, in_box): (ClipRegion, bool),
) -> Result<(), RenderError> {
    let Some(cam) = p.camera else {
        return Ok(());
    };
    let Some(seen) = seen_through(p, &cam, &ground.card()) else {
        return Ok(());
    };
    let strength = |stand: &StandSpec, mirror: bool| {
        if mirror { stand.mirror } else { stand.shadow }
    };
    for mirror in [false, true] {
        let left = clear_target(p, enc, "kino-left-on-ground");
        let mut any = false;
        for node in standing {
            let Some(stand) = &node.stand else { continue };
            if strength(stand, mirror) > LEAST {
                any |= leave_one(
                    p,
                    enc,
                    (ground, &seen),
                    (node, stand),
                    &left,
                    (mirror, in_box),
                )?;
            }
        }
        if !any {
            continue;
        }
        // The ground is out of focus here and there, and a shadow on it just as much.
        let blurred = match lens_on(p, ground).filter(|_| !mirror) {
            Some(uniforms) => {
                let (ctx, format) = (p.ctx, p.pool.format);
                let sharp =
                    programs::store(p).with_mips(&ctx.device, &ctx.queue, enc, &left, format);
                let out = clear_target(p, enc, "kino-shadow-in-lens");
                let target = (&out.view, format);
                passes(p).run(&ctx.device, enc, "fs_lens", &uniforms, &sharp, target);
                out
            }
            None => left,
        };
        composite_quad(
            p.ctx,
            enc,
            &blurred.view,
            surface,
            &p.pool.alt,
            fullscreen_quad_mvp(),
            if in_box { ground.opacity as f32 } else { 1.0 },
            "source-atop",
            None,
            clip,
            true,
            false,
            p.color_space,
            p.out_w,
            p.out_h,
        );
    }
    Ok(())
}

/// Adds one layer's shadow or reflection to `left`. False when there is nothing to see of it.
fn leave_one(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    (ground, (to_canvas, to_card)): (&RenderNode, &(Rows, Rows)),
    (node, stand): (&RenderNode, &StandSpec),
    left: &RenderTarget,
    (mirror, in_box): (bool, bool),
) -> Result<bool, RenderError> {
    let Some(cam) = p.camera else {
        return Ok(false);
    };
    let (floor, card, eye) = (ground.card(), node.card(), eye(p, &cam));
    let mut laid = cam;
    laid.laid = Some(if mirror {
        laid_as_mirror(&floor, eye)
    } else {
        laid.dof_strength = 0.0;
        laid_as_shadow(&floor, eye, [stand.fall_x, stand.fall_y])
    });
    let Some((_, back)) = seen_through(p, &laid, &card) else {
        return Ok(false);
    };
    let mut own = node.clone();
    own.stand = None;
    own.blend_mode = "normal".to_string();
    let picture = clear_target(p, enc, "kino-standing");
    p.camera = Some(laid);
    let drawn = render_node_into(p, enc, &own, &picture, ClipRegion::default());
    p.camera = Some(cam);
    drawn?;

    let (ctx, format) = (p.ctx, p.pool.format);
    let picture = programs::store(p).with_mips(&ctx.device, &ctx.queue, enc, &picture, format);
    let (top, under) = over_canvas(&back, height_over(&card, &floor, eye));
    // How many of the ground's own pixels one pixel of the room is.
    let own_px = |v: [f64; 4]| {
        let [x, y, z, _] = floor.model.transform_vec4(v);
        1.0 / (x * x + y * y + z * z).sqrt().max(1e-9)
    };
    let (spread, tint) = if mirror {
        (stand.mirror_blur, [1.0, 1.0, 1.0, stand.mirror as f32])
    } else {
        let color = parse_css_color(&stand.color).unwrap_or(Rgba::new(0, 0, 0, 255, false));
        let light = |v: u8| {
            let v = f32::from(v) / 255.0;
            if p.color_space == ColorSpace::LinearHdr {
                srgb_to_linear(v)
            } else {
                v
            }
        };
        let strength = stand.shadow * f64::from(color.a) / 255.0;
        let tint = [
            light(color.r),
            light(color.g),
            light(color.b),
            strength as f32,
        ];
        (stand.soft, tint)
    };
    let uniforms = GroundUniforms {
        to_canvas: columns(to_canvas),
        to_card: columns(to_card),
        top,
        under,
        tint,
        size: canvas_size(p, &floor),
        spread: [
            own_px([1.0, 0.0, 0.0, 0.0]) as f32,
            own_px([0.0, 1.0, 0.0, 0.0]) as f32,
            spread as f32,
            if in_box { 1.0 } else { 0.0 },
        ],
        ..GroundUniforms::default()
    };
    let entry = if mirror { "fs_mirror" } else { "fs_shadow" };
    let target = (&left.view, format);
    passes(p).run(&ctx.device, enc, entry, &uniforms, &picture, target);
    Ok(true)
}
