//! What letters land on (`//! solid on rock`): the solid part of another layer as it is at one tick,
//! and how each spot of it moved since the tick before.

use kino_program::Header;

use super::*;
use crate::program_gpu::Rock;

/// Where the rock and the letters' layer stood at one tick: the rock's box to the canvas, and the
/// canvas to the letters' layer.
type Stood = (Warp, Warp);

/// The last tick's places, so the tick before is only sampled when nothing is known of it.
#[derive(Default)]
pub(super) struct Before(Option<(i64, Stood)>);

/// `a` after `b`, both as columns.
fn after(a: &Warp, b: &Warp) -> Warp {
    std::array::from_fn(|col| {
        std::array::from_fn(|row| {
            let part = |k: usize| f64::from(a[k][row]) * f64::from(b[col][k]);
            if row < 3 {
                (part(0) + part(1) + part(2)) as f32
            } else {
                0.0
            }
        })
    })
}

/// Reads the input that letters land on at the tick `p.time` stands at. `then` is the letters'
/// layer there, and `earlier` the time of the tick before, if there is one.
#[allow(clippy::too_many_arguments)]
pub(super) fn read_rock(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    (node, then): (&RenderNode, &RenderNode),
    call: &ProgramCall,
    header: &Header,
    tree: &RenderTree,
    (tick, earlier): (i64, Option<f64>),
    before: &mut Before,
) -> Result<Option<Rock>, RenderError> {
    let Some(input) = header.bumps.on.and_then(|on| header.inputs.get(on)) else {
        return Ok(None);
    };
    let found = input_layer(node, call, &input.name, Some(tree), &p.copies)?;
    let (rock, own) = (place(&found, p), place(then, p));
    let was = match (before.0, earlier) {
        (Some((at, stood)), _) if at == tick - 1 => Some(stood),
        (_, Some(time)) => {
            let tree = tree_at(p, time)?;
            let camera = p.camera;
            p.camera = tree
                .as_ref()
                .and_then(|t| t.camera.as_ref())
                .map(|c| c.state);
            let rock = input_layer(node, call, &input.name, tree.as_deref(), &p.copies);
            let own = tree
                .as_ref()
                .and_then(|t| find_here(&t.nodes, &node.id, &p.copies))
                .map(|own| place(&own, p).to_local);
            let rock = rock.map(|rock| place(&rock, p).to_canvas);
            p.camera = camera;
            rock.ok().zip(own)
        }
        _ => None,
    };
    before.0 = Some((tick, (rock.to_canvas, own.to_local)));
    let moved = was.filter(|was| *was != (rock.to_canvas, own.to_local) && !rock.flat);
    let picture = draw_layer(p, enc, tree, &found, None)?;
    let (ctx, units) = (p.ctx, p.scene_w / p.out_w as f32);
    let field = store(p).edge_field(&ctx.device, &ctx.queue, enc, &picture, units);
    let size = [then.transform.width, then.transform.height];
    Ok(Some(Rock {
        field,
        to_canvas: own.to_canvas,
        was: moved.map(|(rock_was, own_was)| {
            let on_rock = after(&rock.to_local, &own.to_canvas);
            after(&own_was, &after(&rock_was, &on_rock))
        }),
        layer: size.map(|side| side.max(1.0) as f32),
        scene: [p.scene_w, p.scene_h],
        to_come: 0.0,
        step: 1.0,
    }))
}
