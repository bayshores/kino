//! The lists of numbers a program reads (`//! data bites`), packed as its shader finds them: a
//! row for each list (where it starts, how many rows it has, where its rows are in order of time),
//! then the rows themselves.

use super::*;

/// The buffer with every list of `call`, or nothing for a program that reads none.
pub(super) fn read_lists(
    p: &mut NodePassCtx<'_>,
    node: &RenderNode,
    call: &ProgramCall,
    header: &Header,
) -> Result<Option<wgpu::Buffer>, RenderError> {
    if header.data.is_empty() {
        return Ok(None);
    }
    let (doc, scene) = p
        .doc_ctx
        .ok_or_else(|| problem(node, "its lists need the whole document"))?;
    let mut rows = vec![[0.0_f32; 4]; header.data.len()];
    for (i, name) in header.data.iter().enumerate() {
        let list = call.data.get(name).unwrap_or(name);
        let found = doc
            .data_rows(scene, list)
            .ok_or_else(|| problem(node, format!("there is no list \"{list}\" in this project")))?;
        let first = rows.len();
        rows.extend(found.iter().map(|row| {
            let mut full = [0.0; 4];
            for (to, from) in full.iter_mut().zip(row) {
                *to = *from as f32;
            }
            full
        }));
        let mut by_time = first;
        if !rows[first..].is_sorted_by(|a, b| a[0] <= b[0]) {
            by_time = rows.len();
            rows.extend_from_within(first..);
            rows[by_time..].sort_by(|a, b| a[0].total_cmp(&b[0]));
        }
        rows[i] = [first as f32, found.len() as f32, by_time as f32, 0.0];
    }
    let device = &p.ctx.device;
    Ok(Some(store(p).lists(device, &rows)))
}
