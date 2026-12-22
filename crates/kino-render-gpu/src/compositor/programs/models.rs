//! The 3D objects a program reads (`//! model bust`), found by the media file each name stands for.

use super::*;
use crate::program_gpu::ModelViews;

/// The objects of `call` on the GPU, or nothing for a program that reads none.
pub(super) fn read_models(
    p: &mut NodePassCtx<'_>,
    node: &RenderNode,
    call: &ProgramCall,
    header: &Header,
) -> Result<Option<ModelViews>, RenderError> {
    if header.models.is_empty() {
        return Ok(None);
    }
    let mut found = Vec::with_capacity(header.models.len());
    for name in &header.models {
        let src = call.models.get(name).ok_or_else(|| {
            problem(
                node,
                format!("`//! model {name}` has no file: give models {{{name}: \"<media>\"}}"),
            )
        })?;
        let files = p
            .external
            .ok_or_else(|| problem(node, "its 3D models need the project's files"))?;
        found.push(
            files
                .model(src)
                .map_err(|why| problem(node, format!("model `{name}`: {why}")))?,
        );
    }
    let (device, queue) = (&p.ctx.device, &p.ctx.queue);
    Ok(Some(store(p).models(device, queue, &found)))
}
