//! The frames a program reads at other moments: this layer's, its inputs' and both shots of a
//! transition, earlier and later, kept on fixed beats of the clock.

use kino_program::{LEAVING, TIME_SOURCES};

use super::*;

/// Frames drawn before they are sent to the GPU, so filling a whole ring does not pile up.
const DRAWS_PER_SUBMIT: u32 = 16;
/// How far from the end the last frame of a scene or a change is taken.
const BEFORE_END: f64 = 2e-3;

/// A clip that has not started or is over holds its first or last frame: that is the picture
/// `media.frame` already points at.
fn hold(node: &mut RenderNode) {
    if let Some(media) = node.media.as_mut().filter(|media| !media.frame.visible) {
        media.frame.visible = true;
        node.visible = true;
    }
}

/// The picture `source` as it is in `tree`; nothing when it is not there yet.
fn draw_source(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    tree: &RenderTree,
    node: &RenderNode,
    (fx, call): (&EvaluatedEffect, &ProgramCall),
    header: &Header,
    source: usize,
) -> Result<Option<RenderTarget>, RenderError> {
    if source == LEAVING || (source == 0 && is_change(call)) {
        let side = if source == LEAVING {
            FROM_SHOT
        } else {
            TO_SHOT
        };
        let mut shot = shot_nodes(tree, node, (fx, call), side)?;
        // A shot of several clips in a row shows one at a time, so they hold only when all are off.
        if !shot.iter().any(|layer| layer.visible) {
            shot.iter_mut().for_each(hold);
        }
        return draw_alone(p, enc, tree, &shot).map(Some);
    }
    if source == 0 {
        let Some(found) = find_here(&tree.nodes, &node.id, &p.copies) else {
            return Ok(None);
        };
        let mut then = found.into_owned();
        hold(&mut then);
        return draw_layer(p, enc, tree, &then, Some(&fx.operation_id)).map(Some);
    }
    let name = &header.inputs[source - 1].name;
    let mut then = input_layer(node, call, name, Some(tree), &p.copies)?.into_owned();
    hold(&mut then);
    draw_layer(p, enc, tree, &then, None).map(Some)
}

/// Fills the stack of kept frames and gives it to the program. Every frame belongs to one beat of
/// the clock, so the next output frame reuses all but the newest, and any frame comes out the same
/// however it is reached.
pub(super) fn read_past(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    node: &RenderNode,
    (fx, call): (&EvaluatedEffect, &ProgramCall),
    program: &Program,
    (views, frame): (&mut ProgramViews, &mut ProgramFrame),
) -> Result<(), RenderError> {
    let (header, times) = (&program.header, &program.times);
    let every = f64::from(header.every);
    let count = i64::from(header.history.max(1));
    let rings = times.rings(header.history.max(1));
    let newest = (p.time / every + 1e-6).floor() as i64;
    let key = state_key(p, node, fx, 1);
    let (ctx, format) = (p.ctx, p.pool.format);
    let layers = times.kept(header.history.max(1)).max(1);
    let size = [p.out_w, p.out_h, layers];
    let mut past = store(p).take_past(&ctx.device, key, size, format);

    // After the scene there is nothing to see but its last frame.
    let ends = p
        .shot
        .filter(|_| times.ahead != 0)
        .and_then(|shot| (shot.doc.scenes.iter()).find(|scene| scene.id == shot.scene_id))
        .map_or(f64::INFINITY, |scene| {
            (scene.duration - BEFORE_END).max(0.0)
        });
    // Shots asked for by name are held outside their change: one has left, one is not there yet.
    let began = ((p.time - fx.time) * 1e6).round() / 1e6;
    let moment = |source: usize, beat: i64| {
        // Before the scene there is nothing to see but its first frame.
        let time = (beat as f64 * every).max(0.0).min(ends);
        match source {
            LEAVING => time.min(began + call.duration - BEFORE_END),
            0 if times.shots => time.max(began),
            _ => time,
        }
    };
    let first = newest + 1 - if times.back == 0 { 0 } else { count };
    let last = newest + if times.ahead == 0 { 0 } else { count };
    // The picture last drawn of each source: beats past an edge all show the same one.
    let mut drawn: [Option<(f64, Option<RenderTarget>)>; TIME_SOURCES] = Default::default();
    let mut stale = Vec::new();
    let mut sent = None;
    let mut waiting = 0;
    let apart = p.ahead;
    p.ahead |= times.ahead != 0;
    for beat in first..=last {
        let mut tree: Option<Tree> = None;
        for source in 0..TIME_SOURCES {
            let wanted = if beat > newest {
                times.reads_ahead(source)
            } else {
                times.reads_back(source)
            };
            let slot = rings[source].slot(beat);
            if !wanted || past.ticks[slot] == beat {
                continue;
            }
            let time = moment(source, beat);
            let missed = p.raster_cache.missing;
            if drawn[source].as_ref().is_none_or(|(at, _)| *at != time) {
                if tree.as_ref().is_none_or(|tree| tree.time != time) {
                    tree = tree_at(p, time)?;
                }
                let then = tree.clone().ok_or_else(|| {
                    problem(node, "reading other moments needs the whole document")
                })?;
                let picture = draw_source(p, enc, &then, node, (fx, call), header, source)?;
                drawn[source] = Some((time, picture));
                waiting += 1;
            }
            let picture = drawn[source]
                .as_ref()
                .and_then(|(_, picture)| picture.as_ref());
            let (device, queue) = (&ctx.device, &ctx.queue);
            store(p).keep_past(device, queue, enc, &mut past, slot, beat, picture, format);
            // A clip that was not ready is drawn again next time.
            if p.raster_cache.missing != missed {
                stale.push(slot);
                drawn[source] = None;
            }
            if waiting >= DRAWS_PER_SUBMIT {
                send(p, enc, &mut sent)?;
                waiting = 0;
            }
        }
    }
    p.ahead = apart;
    for slot in stale {
        past.ticks[slot] = i64::MIN;
    }
    frame.past = [
        (p.time - newest as f64 * every).max(0.0) as f32,
        0.0,
        0.0,
        0.0,
    ];
    frame.field[2] = count as f32;
    frame.field[3] = header.every;
    for (place, ring) in frame.times.iter_mut().zip(rings) {
        let slots = ring.slots.max(1);
        let head = newest.rem_euclid(i64::from(slots));
        *place = [ring.first as f32, slots as f32, head as f32, 0.0];
    }
    views.past = Some(store(p).put_past(key, past));
    Ok(())
}
