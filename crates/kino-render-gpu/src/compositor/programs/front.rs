//! What stands in front of a fire: a layer drawn alone, whose shape holds the fire back.

use super::*;

/// The layer that stands in front of a fire, drawn alone.
pub(in crate::compositor) fn draw_front(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    fx: &EvaluatedEffect,
) -> Result<Option<RenderTarget>, RenderError> {
    let Some(id) = fx.parameters.get("front").and_then(|v| v.as_str()) else {
        return Ok(None);
    };
    let Some(tree) = tree_now(p)? else {
        return Ok(None);
    };
    let Some(found) = find_here(&tree.nodes, id, &p.copies) else {
        return Ok(None);
    };
    draw_layer(p, enc, &tree, &found, None).map(Some)
}
