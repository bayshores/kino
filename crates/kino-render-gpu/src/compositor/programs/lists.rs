//! The lists of numbers a program reads (`//! data bites`), packed as its shader finds them: a
//! row for each list (where it starts, how many rows it has, where its rows are in order of time),
//! then the rows themselves. The boxes of a text's words (`note_word(i)`) come after them.

use super::*;

/// The buffer with every list of `call`, or nothing for a program that reads none.
pub(super) fn read_lists(
    p: &mut NodePassCtx<'_>,
    node: &RenderNode,
    call: &ProgramCall,
    header: &Header,
    tree: Option<&RenderTree>,
) -> Result<Option<wgpu::Buffer>, RenderError> {
    if header.data.is_empty() && header.boxes.is_empty() {
        return Ok(None);
    }
    let mut rows = vec![[0.0_f32; 4]; header.data.len() + header.boxes.len()];
    for (i, name) in header.data.iter().enumerate() {
        let shot = p
            .shot
            .ok_or_else(|| problem(node, "its lists need the whole document"))?;
        let list = call.data.get(name).unwrap_or(name);
        let found = shot
            .doc
            .data_rows(shot.scene_id, list)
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
    for (i, (from, units)) in header.boxes.iter().enumerate() {
        let text = match from {
            Some(input) => input_layer(node, call, &header.inputs[*input].name, tree, &p.copies)?,
            None => Cow::Borrowed(node),
        };
        let job = letter_job(p, &text, "", *units)?;
        let found = store(p).letter_boxes(&job).map_err(|e| problem(&text, e))?;
        let first = rows.len() as f32;
        rows[header.data.len() + i] = [first, found.len() as f32, first, 0.0];
        rows.extend(found);
    }
    let device = &p.ctx.device;
    Ok(Some(store(p).lists(device, &rows)))
}
