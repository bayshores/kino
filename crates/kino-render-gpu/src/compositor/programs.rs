//! Runs a layer's GPU program: gathers what it reads (the layer, other layers, earlier frames, its
//! own state), moves its state on, and draws it.
//!
//! A state always counts its steps from the program's own start, never from the frame before, so
//! any frame renders the same whether it is reached by playing or by jumping to it.

use std::borrow::Cow;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Instant;

mod rock;

use kino_anim::ProgramCall;
use kino_geom::camera::camera_lens;
use kino_program::{
    Edge, FROM_SHOT, Header, ParamKind, Program, TO_SHOT, Units, binding, is_shot_input,
};
use kino_schema::{Layer, Scene};

use super::*;
use crate::flow_gpu::FLOW_RATE;
use crate::program_gpu::{
    LetterJob, Moving, ProgramFrame, ProgramStore, ProgramViews, ReadyProgram, Slot, Solid,
    StageJob, Warp, check_count, crowd_cell, draw_full, draw_solid,
};
use crate::raster_cache::{MusicFrame, raster_grid};

mod around;
mod lists;
mod models;
mod past;

/// How deep programs may read layers that run programs themselves.
const MAX_NESTING: u8 = 3;
/// State steps sent to the GPU at once during a long catch-up.
const STEPS_PER_SUBMIT: i64 = 24;
/// Moved dots sent at once: one that looks at its neighbors counts for several, so a submit stays
/// far from the time a GPU allows it.
const DOTS_PER_SUBMIT: u64 = 4_000_000;
const NEIGHBOR_COST: u64 = 8;
const SOLID_LETTER_COST: u64 = 2_000;
/// The state's longest side, in cells.
const STATE_SIDES: (f32, f32) = (64.0, 2_048.0);

pub(super) use around::Around;

type Tree = Rc<RenderTree>;

/// `with_effect` names the effect.
fn problem(node: &RenderNode, what: impl std::fmt::Display) -> RenderError {
    RenderError::Program {
        layer: node.id.clone(),
        name: node.name.clone(),
        effect: String::new(),
        message: what.to_string(),
    }
}

/// Names the effect that failed, unless a program it reads failed first.
pub(super) fn with_effect(err: RenderError, fx: &EvaluatedEffect) -> RenderError {
    match err {
        RenderError::Program {
            layer,
            name,
            effect,
            message,
        } if effect.is_empty() => RenderError::Program {
            layer,
            name,
            effect: fx.operation_id.clone(),
            message,
        },
        other => other,
    }
}

fn no_ids() -> &'static HashSet<&'static str> {
    static NONE: OnceLock<HashSet<&'static str>> = OnceLock::new();
    NONE.get_or_init(HashSet::new)
}

/// Where a layer's box sits on the canvas: from its uv to the canvas (0..1) and back, and its two
/// edges as they are at its middle.
struct Placed {
    to_canvas: Warp,
    to_local: Warp,
    axes: [f32; 4],
    /// It is turned edge-on or scaled to nothing, so none of it shows.
    flat: bool,
}

fn place(node: &RenderNode, p: &NodePassCtx<'_>) -> Placed {
    let camera = p.camera.filter(|_| !node.flat);
    let mvp = build_node_box_mvp(node, p.scene_w, p.scene_h, camera.as_ref());
    // The columns of the way to the canvas: along u, along v, and the corner.
    let column = |i: usize| {
        let c = mvp[i].map(f64::from);
        [(c[0] + c[3]) * 0.5, (c[3] - c[1]) * 0.5, c[3]]
    };
    let (mut u, mut v, mut o) = (column(0), column(1), column(3));
    let middle = (u[2] + v[2]) * 0.5 + o[2];
    // Its size only: the sign says what is in front of the eye and what is behind it.
    let middle = middle.abs().max(1e-9);
    for part in [&mut u, &mut v, &mut o] {
        *part = part.map(|x| x / middle);
    }
    let cross = |a: [f64; 3], b: [f64; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let area = (0..3).map(|i| u[i] * cross(v, o)[i]).sum::<f64>();
    let flat = area.abs() < 1e-9;
    let rows = [cross(v, o), cross(o, u), cross(u, v)];
    let warp = |at: &dyn Fn(usize, usize) -> f64| -> Warp {
        let cell = |col, row| if row < 3 { at(col, row) as f32 } else { 0.0 };
        std::array::from_fn(|col| std::array::from_fn(|row| cell(col, row)))
    };
    let edge = |e: [f64; 3], i: usize| (e[i] - ((u[i] + v[i]) * 0.5 + o[i]) * e[2]) as f32;
    Placed {
        to_canvas: warp(&|col, row| [u, v, o][col][row]),
        to_local: warp(&|col, row| if flat { 0.0 } else { rows[row][col] / area }),
        axes: [edge(u, 0), edge(u, 1), edge(v, 0), edge(v, 1)],
        flat,
    }
}

const SAME: Warp = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
];

/// The whole canvas, which is what a transition's `uv` covers.
const CANVAS: Placed = Placed {
    to_canvas: SAME,
    to_local: SAME,
    axes: [1.0, 0.0, 0.0, 1.0],
    flat: false,
};

/// A layer of an earlier or later tree, standing where the copy being drawn stands: inside a
/// repeated group the tree holds it once, and each copy moves it.
fn find_here<'t>(
    nodes: &'t [RenderNode],
    id: &str,
    copies: &[(String, usize)],
) -> Option<Cow<'t, RenderNode>> {
    nodes.iter().find_map(|node| {
        if node.id == id {
            return Some(Cow::Borrowed(node));
        }
        let copy = copies
            .iter()
            .find(|(group, _)| *group == node.id)
            .and_then(|(_, i)| Some(repeater_for_node(node)?.copies.get(*i)?.matrix));
        let Some(copy) = copy.filter(|_| node.lens.is_none()) else {
            return find_here(&node.children, id, copies);
        };
        let child = node
            .children
            .iter()
            .find(|c| c.id == id || find_node_by_id(&c.children, id).is_some())?;
        let moved = retransform_node_subtree(child, node.transform.world_matrix.multiply(copy));
        let found = find_here(std::slice::from_ref(&moved), id, copies)?;
        Some(Cow::Owned(found.into_owned()))
    })
}

fn is_change(call: &ProgramCall) -> bool {
    call.inputs.contains_key(FROM_SHOT)
}

/// The transition program that draws this layer's arrival at this moment, when one is running.
pub(super) fn change_on(node: &RenderNode) -> Option<usize> {
    let running = |fx: &EvaluatedEffect| fx.program.as_ref().is_some_and(|call| is_change(call));
    node.effects.iter().position(running)
}

/// The layers a running transition draws in place of the layers themselves. `drawn` says whether
/// the layer that carries the transition is drawn at all.
pub(super) fn taken_layers(
    nodes: &[RenderNode],
    drawn: &dyn Fn(&str) -> bool,
) -> Rc<HashSet<String>> {
    fn collect(nodes: &[RenderNode], drawn: &dyn Fn(&str) -> bool, out: &mut HashSet<String>) {
        for node in nodes.iter().filter(|n| n.visible && drawn(&n.id)) {
            if let Some(call) = change_on(node).and_then(|i| node.effects[i].program.as_ref()) {
                let shots = call.inputs.iter().filter(|(name, _)| is_shot_input(name));
                out.extend(shots.map(|(_, id)| id.clone()));
            }
            collect(&node.children, drawn, out);
        }
    }
    let mut out = HashSet::new();
    collect(nodes, drawn, &mut out);
    Rc::new(out)
}

/// The camera of a scene at another time, which sees it laid the same way as now: a shadow is of
/// what its layer reads, too.
fn camera_of(p: &NodePassCtx<'_>, tree: Option<&RenderTree>) -> Option<CameraState> {
    let tree = tree?;
    let camera = match &p.inside {
        Some(id) => find_node_by_id(&tree.nodes, id)?.lens.as_ref(),
        None => tree.camera.as_ref(),
    };
    let mut camera = camera?.state;
    camera.laid = p.camera.and_then(|now| now.laid);
    Some(camera)
}

/// Whether a program on the layer reads what is behind it.
pub(super) fn reads_behind(p: &mut NodePassCtx<'_>, node: &RenderNode) -> bool {
    let (ctx, format) = (p.ctx, p.pool.format);
    let calls = node.effects.iter().filter_map(|fx| fx.program.as_ref());
    calls.into_iter().any(|call| {
        store(p)
            .ready(&ctx.device, &call.code, format)
            .is_ok_and(|ready| ready.program.draw_reads & (1 << binding::BEHIND) != 0)
    })
}

/// The store, made on first use.
pub(super) fn store<'s>(p: &'s mut NodePassCtx<'_>) -> &'s mut ProgramStore {
    let device = &p.ctx.device;
    p.programs.get_or_insert_with(|| ProgramStore::new(device))
}

/// Where the next pass of this program writes its times.
fn slot(
    p: &mut NodePassCtx<'_>,
    node: &RenderNode,
    fx: &EvaluatedEffect,
    step: bool,
) -> Option<Slot> {
    let layer = (node.id.as_str(), node.name.as_str());
    store(p).watch.slot(layer, &fx.operation_id, step)
}

/// Builds the programs of these layers that are not built yet, all at once.
pub(super) fn build_all(
    programs: &mut Option<ProgramStore>,
    device: &wgpu::Device,
    nodes: &[RenderNode],
    format: wgpu::TextureFormat,
) {
    fn collect<'n>(nodes: &'n [RenderNode], out: &mut Vec<&'n str>) {
        for node in nodes.iter().filter(|n| n.visible) {
            let calls = node.effects.iter().filter_map(|fx| fx.program.as_ref());
            out.extend(calls.map(|call| call.code.as_str()));
            collect(&node.children, out);
        }
    }
    let mut codes = Vec::new();
    collect(nodes, &mut codes);
    if codes.len() > 1 {
        programs
            .get_or_insert_with(|| ProgramStore::new(device))
            .build_all(device, codes.into_iter(), format);
    }
}

/// Names everything that decides a kept state: an edit anywhere in the scene starts it over.
fn state_key(p: &mut NodePassCtx<'_>, node: &RenderNode, fx: &EvaluatedEffect, kind: u8) -> u64 {
    let scene = match p.scene_hash {
        Some(known) => known,
        None => {
            let mut hash = DefaultHasher::new();
            p.shot.map(Shot::hash).hash(&mut hash);
            // A font that arrives later changes the text already drawn.
            p.fonts.version().hash(&mut hash);
            p.opts.design.hash(&mut hash);
            let known = hash.finish();
            p.scene_hash = Some(known);
            known
        }
    };
    let mut hash = DefaultHasher::new();
    (scene, kind, &node.id, &fx.operation_id).hash(&mut hash);
    (p.out_w, p.out_h).hash(&mut hash);
    let change = fx.program.as_ref().is_some_and(|call| is_change(call));
    let doc = p.shot.map(|shot| shot.doc).filter(|_| !change);
    for changed in [&p.opts.skip_effects, &p.opts.show_cut] {
        effects_reaching(doc, &node.id, changed).hash(&mut hash);
    }
    texts_reaching(doc, &node.id, &p.opts.blank_text).hash(&mut hash);
    (p.program_depth, &p.copies).hash(&mut hash);
    p.around.as_ref().map(|around| around.key()).hash(&mut hash);
    if kind == 1
        && let Some(laid) = p.camera.and_then(|c| c.laid)
    {
        // These are pictures, so the ones of a shadow are kept apart.
        format!("{laid:?}").hash(&mut hash);
    }
    // A program read ahead of time keeps other states than the same one read as it is now.
    p.ahead.hash(&mut hash);
    hash.finish()
}

/// Every layer, and whether a program on layer `id` can read it: a layer reaches every layer and
/// component its own text names, and the layers inside it. `None` when that cannot be told.
fn reached_from<'a>(doc: Option<&'a Document>, id: &str) -> Option<Vec<(&'a Layer, bool)>> {
    let layers: Vec<(&Scene, &Layer, String)> = (doc?.scenes.iter())
        .flat_map(|scene| scene.layers.iter().map(move |layer| (scene, layer)))
        .map(|(scene, layer)| {
            let text = serde_json::to_string(layer).unwrap_or_default();
            (scene, layer, text)
        })
        .collect();
    let mut reached: Vec<bool> = layers.iter().map(|(_, l, _)| l.id == id).collect();
    let mut open: Vec<usize> = (0..layers.len()).filter(|&at| reached[at]).collect();
    if open.is_empty() {
        return None;
    }
    while let Some(at) = open.pop() {
        let (_, from, text) = &layers[at];
        for (to, (scene, layer, _)) in layers.iter().enumerate() {
            if !reached[to]
                && (layer.parent_id.as_ref() == Some(&from.id)
                    || text.contains(&layer.id)
                    || text.contains(&scene.id))
            {
                reached[to] = true;
                open.push(to);
            }
        }
    }
    let known = layers.iter().zip(reached);
    Some(known.map(|((_, layer, _), at)| (*layer, at)).collect())
}

/// The effects of `changed` that can change what a program on layer `id` reads, so leaving out any
/// other one keeps its state. What cannot be told apart counts, and so does a transition: it
/// decides which layers are drawn at all.
pub(crate) fn effects_reaching<'a>(
    doc: Option<&Document>,
    id: &str,
    changed: &'a [String],
) -> Vec<&'a String> {
    if changed.is_empty() {
        return Vec::new();
    }
    let Some(layers) = reached_from(doc, id) else {
        return changed.iter().collect();
    };
    let counts = |effect: &&String| {
        let on = layers.iter().find_map(|(layer, at)| {
            let own = layer
                .animations
                .iter()
                .find(|a| a.id() == effect.as_str())?;
            Some((own, *at))
        });
        on.is_none_or(|(own, reached)| {
            let text = || serde_json::to_string(own).unwrap_or_default();
            reached || text().contains("transition") || text().contains(FROM_SHOT)
        })
    };
    changed.iter().filter(counts).collect()
}

/// The layers of `blank` a program on layer `id` can read, so checking whether some other text
/// shows does not run its state again from the start.
pub(crate) fn texts_reaching<'a>(
    doc: Option<&Document>,
    id: &str,
    blank: &'a [String],
) -> Vec<&'a String> {
    if blank.is_empty() {
        return Vec::new();
    }
    let Some(layers) = reached_from(doc, id) else {
        return blank.iter().collect();
    };
    let read = |text: &&String| {
        let on = layers.iter().find(|(layer, _)| layer.id == **text);
        on.is_none_or(|(_, reached)| *reached)
    };
    blank.iter().filter(read).collect()
}

/// The tree as the canvas being drawn shows it.
fn seen(p: &NodePassCtx<'_>, tree: RenderTree) -> Tree {
    Rc::new(match &p.around {
        Some(around) => around.seen(tree),
        None => tree,
    })
}

fn moment_of(p: &NodePassCtx<'_>, shot: &Shot<'_>, time: f64) -> Result<RenderTree, RenderError> {
    if p.written {
        shot.written(time, p.opts, p.fonts)
    } else {
        shot.tree(time, p.opts, p.fonts)
    }
}

fn tree_at(p: &NodePassCtx<'_>, time: f64) -> Result<Option<Tree>, RenderError> {
    let tree = p.shot.map(|shot| moment_of(p, shot, time));
    Ok(tree.transpose()?.map(|tree| seen(p, tree)))
}

/// Runs `work` in the motion of `node` as it is written, at the moment of it that shows: what a
/// program remembers and looks back at does not care how time bends.
fn as_written<R>(
    p: &mut NodePassCtx<'_>,
    node: &RenderNode,
    work: impl FnOnce(&mut NodePassCtx<'_>) -> R,
) -> R {
    let Some(bent) = node.bent else {
        return work(p);
    };
    let kept = (
        std::mem::replace(&mut p.written, true),
        std::mem::replace(&mut p.time, bent.time),
        (p.held.take(), p.tree_now.take()),
    );
    let done = work(p);
    (p.written, p.time, (p.held, p.tree_now)) = kept;
    done
}

/// The scene as it is now, sampled once for a frame.
fn tree_now(p: &mut NodePassCtx<'_>) -> Result<Option<Tree>, RenderError> {
    if let Some(known) = p.tree_now.as_ref().filter(|t| t.time == p.time) {
        return Ok(Some(known.clone()));
    }
    let mut tree = p.shot.map(|shot| moment_of(p, shot, p.time));
    if let (Some(Ok(tree)), Some(held)) = (&mut tree, p.held.filter(|held| held.at == p.time)) {
        // What a program reads keeps one picture per frame too.
        hold_media(&mut tree.nodes, held.media);
    }
    p.tree_now = tree.transpose()?.map(|tree| seen(p, tree));
    Ok(p.tree_now.clone())
}

/// Draws `nodes` of `tree` on `target`, whatever hides them in the picture being made.
fn draw_nodes(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    tree: &RenderTree,
    nodes: &[RenderNode],
    target: &RenderTarget,
) -> Result<(), RenderError> {
    let mut taken = taken_layers(&tree.nodes, &|_| true);
    if nodes.iter().any(|node| taken.contains(&node.id)) {
        let asked_for = |id: &String| nodes.iter().any(|node| node.id == *id);
        taken = Rc::new(taken.iter().filter(|id| !asked_for(id)).cloned().collect());
    }
    let taken = std::mem::replace(&mut p.taken, taken);
    let kept = (p.time, p.camera, p.hidden, p.solo_allow, p.program_depth);
    p.time = tree.time;
    p.camera = camera_of(p, Some(tree));
    p.hidden = no_ids();
    p.solo_allow = None;
    p.program_depth += 1;
    let place = (p.world.take(), p.cards.take());
    let drawn = render_node_list(p, enc, nodes, target, ClipRegion::default());
    (p.world, p.cards) = place;
    (p.time, p.camera, p.hidden, p.solo_allow, p.program_depth) = kept;
    p.taken = taken;
    drawn
}

/// The layers of one shot of a transition as they are at the tree's time, in their own order, with
/// everything on them but the transition.
fn shot_nodes(
    tree: &RenderTree,
    node: &RenderNode,
    (fx, call): (&EvaluatedEffect, &ProgramCall),
    side: &str,
) -> Result<Vec<RenderNode>, RenderError> {
    // A scene played twice has its layers twice; those inside the copy that is off do not count.
    fn collect<'t>(nodes: &'t [RenderNode], ids: &HashSet<&str>, out: &mut Vec<&'t RenderNode>) {
        for node in nodes {
            if ids.contains(node.id.as_str()) {
                out.push(node);
            } else if node.visible {
                collect(&node.children, ids, out);
            }
        }
    }
    let named = call
        .inputs
        .iter()
        .filter(|(name, _)| name.starts_with(side));
    let mut ids: HashSet<&str> = named.map(|(_, id)| id.as_str()).collect();
    if side == TO_SHOT {
        ids.insert(&node.id);
    }
    let mut found = Vec::new();
    collect(&tree.nodes, &ids, &mut found);
    if found.len() < ids.len() {
        return Err(problem(node, format!("a layer of its {side} is gone")));
    }
    let plain = |found: &RenderNode| {
        let mut shown = found.clone();
        shown.effects.retain(|e| e.operation_id != fx.operation_id);
        shown
    };
    Ok(found.into_iter().map(plain).collect())
}

/// Draws some layers of `tree` alone on a clear canvas.
fn draw_alone(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    tree: &RenderTree,
    shown: &[RenderNode],
) -> Result<RenderTarget, RenderError> {
    let target = RenderTarget::new(
        &p.ctx.device,
        p.out_w,
        p.out_h,
        p.pool.format,
        "program-shot",
    );
    clear_rt(enc, &target);
    if p.program_depth < MAX_NESTING {
        draw_nodes(p, enc, tree, shown, &target)?;
    }
    Ok(target)
}

/// Draws one shot of a transition alone, as it is at the tree's time.
fn draw_shot(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    tree: &RenderTree,
    node: &RenderNode,
    change: (&EvaluatedEffect, &ProgramCall),
    side: &str,
) -> Result<RenderTarget, RenderError> {
    let shown = shot_nodes(tree, node, change, side)?;
    draw_alone(p, enc, tree, &shown)
}

/// The picture a program works on: the layer with the effects before it, or the incoming shot.
fn draw_own(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    tree: &RenderTree,
    node: &RenderNode,
    (fx, call): (&EvaluatedEffect, &ProgramCall),
) -> Result<RenderTarget, RenderError> {
    if is_change(call) {
        draw_shot(p, enc, tree, node, (fx, call), TO_SHOT)
    } else {
        draw_layer(p, enc, tree, node, Some(&fx.operation_id))
    }
}

/// Draws one layer of `tree` alone on a clear canvas. With `upto`, only the effects before that
/// one are on it; without, it is the layer as people see it, shown even when it is hidden.
fn draw_layer(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    tree: &RenderTree,
    found: &RenderNode,
    upto: Option<&str>,
) -> Result<RenderTarget, RenderError> {
    let target = RenderTarget::new(
        &p.ctx.device,
        p.out_w,
        p.out_h,
        p.pool.format,
        "program-read",
    );
    clear_rt(enc, &target);
    if p.program_depth >= MAX_NESTING {
        return Ok(target);
    }
    let mut node = found.clone();
    node.blend_mode = "normal".to_string();
    if let Some(id) = upto {
        if let Some(at) = node.effects.iter().position(|e| e.operation_id == id) {
            node.effects.truncate(at);
        }
        node.effect_preset = None;
        node.mask = None;
        node.depth_cut = None;
        if !node.visible {
            return Ok(target);
        }
    }
    node.visible = true;
    node.opacity = 1.0;
    draw_nodes(p, enc, tree, &[node], &target).map(|()| target)
}

/// The most pixels a finer input takes: three times a 1920x1080 picture, both ways.
const MOST_CLOSE_PIXELS: f64 = 5760.0 * 3240.0;

/// Draws one layer alone at `detail` times the picture's own pixels, for a program that goes close
/// to it. A picture that is already large gets less, down to its own size.
fn draw_close(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    tree: &RenderTree,
    found: &RenderNode,
    detail: u8,
) -> Result<RenderTarget, RenderError> {
    let (w, h) = (f64::from(p.out_w), f64::from(p.out_h));
    let side = f64::from(p.ctx.device.limits().max_texture_dimension_2d);
    let times = f64::from(detail)
        .min((MOST_CLOSE_PIXELS / (w * h)).sqrt())
        .min(side / w.max(h));
    if times <= 1.0 {
        return draw_layer(p, enc, tree, found, None);
    }
    let (out_w, out_h) = ((w * times).round() as u32, (h * times).round() as u32);
    let pool = store(p).close.take();
    let pool = pool.filter(|pool| {
        (pool.width, pool.height, pool.color_space) == (out_w, out_h, p.color_space)
    });
    let pool = pool
        .unwrap_or_else(|| Box::new(TargetPool::new(&p.ctx.device, out_w, out_h, p.color_space)));
    let drawn = {
        let mut close = NodePassCtx {
            raster_cache: &mut *p.raster_cache,
            lut_cache: &mut *p.lut_cache,
            programs: &mut *p.programs,
            pool: &pool,
            out_w,
            out_h,
            raster_scale: (p.raster_scale * times as f32).min(4.0),
            // A program on this layer keeps its state at this size apart.
            scene_hash: None,
            taken: p.taken.clone(),
            copies: p.copies.clone(),
            tree_now: p.tree_now.clone(),
            around: p.around.clone(),
            inside: p.inside.clone(),
            looked: p.looked,
            world: None,
            cards: None,
            ..*p
        };
        draw_layer(&mut close, enc, tree, found, None)
    };
    store(p).close = Some(pool);
    drawn
}

fn input_layer<'t>(
    node: &RenderNode,
    call: &ProgramCall,
    name: &str,
    tree: Option<&'t RenderTree>,
    copies: &[(String, usize)],
) -> Result<Cow<'t, RenderNode>, RenderError> {
    let id = call
        .inputs
        .get(name)
        .ok_or_else(|| problem(node, format!("no layer is given for its input `{name}`")))?;
    let tree = tree.ok_or_else(|| problem(node, "its other layers need the whole document"))?;
    find_here(&tree.nodes, id, copies)
        .ok_or_else(|| problem(node, format!("the layer for its input `{name}` is gone")))
}

/// The other layers a program reads, drawn at the tree's time, and where they sit.
#[allow(clippy::too_many_arguments)]
fn read_inputs(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    node: &RenderNode,
    call: &ProgramCall,
    (header, reads, moves): (&Header, u32, u32),
    tree: Option<&RenderTree>,
    (views, frame): (&mut ProgramViews, &mut ProgramFrame),
) -> Result<(), RenderError> {
    for (i, input) in header.inputs.iter().enumerate() {
        let shown = reads & (1 << binding::input(i)) != 0;
        let boxed = header.boxes.iter().any(|(from, _)| *from == Some(i));
        if !shown && !boxed && moves & (2 << i) == 0 {
            continue;
        }
        let mut found = input_layer(node, call, &input.name, tree, &p.copies)?;
        if header.world {
            // A place puts its pictures where it likes: they face the eye, whole.
            found = Cow::Owned(worlds::faced(p, &found).0);
        }
        let kept = p.camera;
        p.camera = camera_of(p, tree);
        let at = place(&found, p);
        p.camera = kept;
        frame.in_canvas[i] = at.to_canvas;
        frame.in_local[i] = at.to_local;
        if let Some(tree) = tree.filter(|_| shown) {
            views.inputs[i] = Some(draw_close(p, enc, tree, &found, input.detail)?.view);
        }
    }
    Ok(())
}

fn color(value: Option<&serde_json::Value>, default: [f32; 4]) -> [f32; 4] {
    let Some(hex) = value.and_then(serde_json::Value::as_str) else {
        return default;
    };
    let hex = hex.trim_start_matches('#');
    match u32::from_str_radix(hex, 16) {
        Ok(v) if hex.len() == 6 => {
            [(v >> 16) & 255, (v >> 8) & 255, v & 255, 255].map(|c| c as f32 / 255.0)
        }
        _ => default,
    }
}

/// How far a text's letters stick out of its box, in shares of the box: lines set tight, a tall
/// font or an outline do that, and a program must not cut them off.
fn letters_reach(
    p: &NodePassCtx<'_>,
    node: &RenderNode,
    call: &ProgramCall,
    size: [f32; 2],
) -> [f32; 4] {
    if is_change(call) || !matches!(node.kind, RenderNodeKind::Text(_)) {
        return [0.0; 4];
    }
    // Every layer is drawn with an empty edge of 2.
    let (across, down, _) = raster_grid(node, p.raster_scale, Some(p.fonts));
    let share = |edge: f32, side: f32| (edge - 2.0).max(0.0) / side;
    [share(across, size[0]), share(down, size[1]), 0.0, 0.0]
}

/// The numbers a program sees, at `seconds` since its start.
fn frame_of(
    p: &NodePassCtx<'_>,
    node: &RenderNode,
    fx: &EvaluatedEffect,
    call: &ProgramCall,
    header: &Header,
    (seconds, tick): (f64, i64),
    state: (u32, u32),
) -> ProgramFrame {
    let (w, h) = (p.out_w as f32, p.out_h as f32);
    let (at, size) = if is_change(call) || header.world {
        (CANVAS, [p.scene_w, p.scene_h])
    } else {
        let size = [node.transform.width, node.transform.height];
        (place(node, p), size.map(|side| side.max(1.0) as f32))
    };
    let mut params = [[0.0; 4]; kino_program::MAX_PARAMS];
    for (slot, param) in params.iter_mut().zip(&header.params) {
        let given = fx.parameters.get(&param.name);
        *slot = match param.kind {
            ParamKind::Number { default, .. } => {
                let value = given.and_then(serde_json::Value::as_f64);
                [value.unwrap_or(default) as f32, 0.0, 0.0, 0.0]
            }
            ParamKind::Color { default } => color(given, default),
        };
    }
    let columns = (header.dots as f32 * size[0] / size[1])
        .sqrt()
        .ceil()
        .max(1.0);
    let rows = (header.dots as f32 / columns).ceil().max(1.0);
    let mut hash = DefaultHasher::new();
    node.id.hash(&mut hash);
    // `p.time` is the tick's own time inside `step`, so a state hears each tick's music.
    let time = node.bent.map_or(p.time, |bent| bent.time);
    let music = (header.hears())
        .then(|| p.external?.music(p.shot?.scene_id, time))
        .flatten()
        .unwrap_or(MusicFrame::REST);
    let began = if is_change(call) {
        time - seconds
    } else {
        call.start
    };
    ProgramFrame {
        res: [w, h, 1.0 / w, 1.0 / h],
        size: [size[0], size[1], 0.0, began as f32],
        axes: at.axes,
        reach: letters_reach(p, node, call, size),
        to_canvas: at.to_canvas,
        to_local: at.to_local,
        clock: [
            seconds as f32,
            (seconds / call.duration.max(1e-6)).clamp(0.0, 1.0) as f32,
            call.duration as f32,
            tick as f32,
        ],
        misc: [
            (hash.finish() % 997) as f32,
            w / p.scene_w,
            if p.color_space == ColorSpace::LinearHdr {
                1.0
            } else {
                0.0
            },
            0.0,
        ],
        shape: [
            columns,
            rows,
            if header.lens > 0.0 {
                header.lens
            } else {
                1.4 * p.scene_h
            },
            header.grid as f32,
        ],
        field: [1.0 / state.0 as f32, 1.0 / state.1 as f32, 0.0, 0.0],
        sound: [music.bass, music.mids, music.treble, music.loud],
        pulse: [music.hit, music.beat, music.bar, music.beats],
        bands: *bytemuck::from_bytes(bytemuck::bytes_of(&music.bands)),
        past: [0.0; 4],
        in_canvas: [SAME; kino_program::MAX_INPUTS],
        in_local: [SAME; kino_program::MAX_INPUTS],
        params,
        times: [[0.0; 4]; kino_program::TIME_SOURCES],
    }
}

/// The layer's distance field and depth map, when the program reads them.
fn read_shape(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    node: &RenderNode,
    layer: &RenderTarget,
    reads: u32,
    views: &mut ProgramViews,
) -> Result<(), RenderError> {
    let (ctx, units) = (p.ctx, p.scene_w / p.out_w as f32);
    if reads & (1 << binding::EDGE) != 0 {
        views.edge = Some(store(p).edge_field(&ctx.device, &ctx.queue, enc, layer, units));
    }
    if reads & (1 << binding::DEPTH) != 0 {
        let map = p
            .external
            .and_then(|e| e.depth_map(&node.id, p.clip_time_of(node)))
            .or_else(|| p.depth_frames.get(&Some(node.id.clone())).cloned())
            .ok_or_else(|| problem(
                    node,
                    "it reads how far away things are, and that is not known for this moment of the picture: run {\"op\":\"depth\",\"layer\":...} on it first",
                ))?;
        views.depth = Some(
            upload_depth_tex(&ctx.device, &ctx.queue, &map)
                .create_view(&wgpu::TextureViewDescriptor::default()),
        );
    }
    Ok(())
}

/// Measures how the pictures in `moves` (bit 0 this layer, then its inputs) moved over the flow
/// tick at `time`. A layer that was not on screen yet has not moved.
fn read_moves(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    node: &RenderNode,
    (fx, call): (&EvaluatedEffect, &ProgramCall),
    header: &Header,
    moves: u32,
    time: f64,
) -> Result<Option<wgpu::TextureView>, RenderError> {
    if moves == 0 {
        return Ok(None);
    }
    let tick = (time * FLOW_RATE + 1e-6).floor() as i64;
    let sources = header.inputs.len() as u32 + 1;
    let (scene, linear) = (
        [p.scene_w, p.scene_h],
        p.color_space == ColorSpace::LinearHdr,
    );
    let device = &p.ctx.device;
    let key = state_key(p, node, fx, 2);
    let mut kept = store(p).flows(device).take(key);
    let missing = moves & !kept.have(tick);
    let missed = p.raster_cache.missing;
    for at in [tick - 1, tick] {
        let mut tree = None;
        for source in (0..sources).filter(|s| missing & (1 << s) != 0) {
            if kept.has_picture(source, at) {
                continue;
            }
            if tree.is_none() && at >= 0 {
                tree = tree_at(p, at as f64 / FLOW_RATE)?;
            }
            let found = match (&tree, source) {
                (None, _) if at >= 0 => {
                    return Err(problem(node, "`flow` needs the whole document"));
                }
                (None, _) => None,
                (Some(tree), 0) => find_here(&tree.nodes, &node.id, &p.copies)
                    .filter(|then| then.visible)
                    .map(|then| (tree, then, Some(fx.operation_id.as_str()))),
                (Some(tree), _) => {
                    let name = &header.inputs[source as usize - 1].name;
                    Some((
                        tree,
                        input_layer(node, call, name, Some(tree), &p.copies)?,
                        None,
                    ))
                }
            };
            let picture = match found {
                Some((tree, then, upto)) => {
                    let layer = draw_layer(p, enc, tree, &then, upto)?;
                    let flows = store(p).flows(device);
                    Some(flows.shrink(device, enc, &layer, scene, linear))
                }
                None => None,
            };
            kept.keep(source, at, picture);
        }
    }
    let flows = store(p).flows(device);
    for source in (0..sources).filter(|s| missing & (1 << s) != 0) {
        flows.measure(device, enc, &mut kept, (source, sources), tick, scene);
    }
    let view = kept.view(tick);
    if p.raster_cache.missing == missed {
        store(p).flows(device).put(key, kept);
    }
    Ok(view)
}

/// Sends the work so far to the GPU and waits for the part before it, so a long catch-up never
/// piles up in memory. Work too heavy for the GPU ends here, not after the whole catch-up.
fn send(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    sent: &mut Option<wgpu::SubmissionIndex>,
) -> Result<(), RenderError> {
    let ctx = p.ctx;
    let next = ctx
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("kino-program-steps"),
        });
    let waiting = Instant::now();
    if let Some(before) = sent.take() {
        let _ = ctx.device.poll(wgpu::PollType::Wait {
            submission_index: Some(before),
            timeout: None,
        });
    }
    let done = std::mem::replace(enc, next).finish();
    *sent = ctx.queue.submit(Some(done));
    let watch = &mut store(p).watch;
    if watch.is_due(waiting.elapsed()) {
        watch.look(&ctx.device, &ctx.queue)?;
    }
    Ok(())
}

/// What a text program needs to take the text of `node` apart.
fn letter_job<'a, 'c: 'a>(
    p: &NodePassCtx<'c>,
    node: &'a RenderNode,
    effect: &'a str,
    units: Units,
) -> Result<LetterJob<'a>, RenderError> {
    let RenderNodeKind::Text(text) = &node.kind else {
        return Err(problem(
            node,
            "only a text layer has letters, words and lines",
        ));
    };
    if repeater_for_node(node).is_some() {
        return Err(problem(
            node,
            "the letters, words and lines of a repeated text cannot be told apart: for text dots use `//! copies` instead of a repeater",
        ));
    }
    let earlier = node.effects.iter().position(|e| e.operation_id == effect);
    Ok(LetterJob {
        node,
        text,
        fonts: p.fonts,
        grid: raster_grid(node, p.raster_scale, Some(p.fonts)),
        blur: node.blur + dof_blur_for_node(p, node),
        from_picture: earlier.is_some_and(|i| i > 0)
            || node.material.is_some()
            || node.procedural.is_some(),
        units,
        effect,
    })
}

/// Seconds a program's own shutter is open. When the scene already draws this frame several times,
/// that is each time's own share, so nothing is blurred twice.
fn shutter_of(p: &NodePassCtx<'_>, node: &RenderNode, header: &Header) -> f32 {
    // A painted picture's, or that of dots and surfaces: a program has one of them.
    let open = header.light.shutter.max(header.open);
    if open <= 0.0 || p.opts.design {
        return 0.0;
    }
    // Slowed motion goes less far while it is open, and frozen motion nowhere.
    let speed = node.bent.map_or(1.0, |bent| bent.speed.abs()) as f32;
    let open = match p.shutter {
        Some(moment) => moment.share as f32,
        None => open / 360.0 / p.opts.fps.max(1.0) as f32,
    };
    open * speed
}

/// The dots a layer is cut into.
fn tile_count(header: &Header, frame: &ProgramFrame) -> u32 {
    if header.ink {
        header.dots
    } else {
        (frame.shape[0] * frame.shape[1]) as u32
    }
}

/// Where the floor and the walls of a program's dots are, from the middle of its layer. The edges
/// of the scene are those of the flat canvas, whatever a camera looks at.
fn edges_of(
    p: &mut NodePassCtx<'_>,
    node: &RenderNode,
    call: &ProgramCall,
    header: &Header,
    size: [f32; 4],
) -> (Option<f32>, Option<[f32; 2]>) {
    let camera = p.camera.take();
    let at = if is_change(call) {
        CANVAS
    } else {
        place(node, p)
    };
    p.camera = camera;
    let here = |x: f32, y: f32, axis: usize| {
        let row = |r: usize| at.to_local[0][r] * x + at.to_local[1][r] * y + at.to_local[2][r];
        let v = (row(axis) / row(2) - 0.5) * size[axis];
        v.is_finite().then_some(v)
    };
    let floor = match header.bumps.floor {
        Edge::Open => None,
        Edge::At(y) => Some(y),
        Edge::Scene => here(0.5, 1.0, 1),
    };
    let walls = match header.bumps.walls {
        Edge::Open => None,
        Edge::At(walls) => Some(walls),
        Edge::Scene => (here(0.0, 0.5, 0).zip(here(1.0, 0.5, 0)))
            .map(|(left, right)| [left.min(right), left.max(right)]),
    };
    (floor, walls)
}

#[cfg(test)]
impl GpuCompositor {
    pub(crate) fn dots_now(&self) -> Vec<[f32; 32]> {
        let store = self.programs.as_ref().expect("a program ran");
        store.dots_now(&self.ctx)
    }
}

/// What a program remembers, after its last step.
struct State {
    now: wgpu::TextureView,
    now2: Option<wgpu::TextureView>,
    dots: Option<wgpu::BindGroup>,
}

/// Whether the steps of a program read a picture, which has the size of the frame being made.
fn steps_read_pictures(ready: &ReadyProgram) -> bool {
    let program = &ready.program;
    // The first two are the frame's own numbers and the sampler.
    let numbers = 0b11 | binding::STATES | (1 << binding::ROWS);
    program.step_reads & !numbers != 0
        || (program.step_moves | program.step_inks | program.step_rims) != 0
        || program.header.bumps.on.is_some()
}

/// Moves the program's state on to `target`. Steps that read no picture run at the scene's own
/// size, so a small check, a draft and the final share one state and move alike.
fn run_steps(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    node: &RenderNode,
    on: (&EvaluatedEffect, &ProgramCall),
    ready: &ReadyProgram,
    state: (u32, u32),
    target: i64,
) -> Result<State, RenderError> {
    let frame = (p.out_w, p.out_h, p.raster_scale);
    if !steps_read_pictures(ready) {
        let whole = |side: f32| (side.round() as u32).max(1);
        (p.out_w, p.out_h, p.raster_scale) = (whole(p.scene_w), whole(p.scene_h), 1.0);
    }
    let ran = run_ticks(p, enc, node, on, ready, state, target);
    (p.out_w, p.out_h, p.raster_scale) = frame;
    ran
}

/// One step of the program's own clock at a time, from the last one kept.
fn run_ticks(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    node: &RenderNode,
    (fx, call): (&EvaluatedEffect, &ProgramCall),
    ready: &ReadyProgram,
    state: (u32, u32),
    target: i64,
) -> Result<State, RenderError> {
    let flies = ready.fly.is_some();
    let header = &ready.program.header;
    let rate = f64::from(header.rate);
    let key = state_key(p, node, fx, 0);
    let ctx = p.ctx;
    let two = ready.step2.is_some() || ready.force.is_some();
    // Dots alone need no pictures of their own.
    let room = if ready.step.is_some() || two {
        state
    } else {
        (1, 1)
    };
    let mut sim = store(p).take_sim(&ctx.device, enc, key, room, (two, flies), target);
    let mut work = 0;
    let (reads, moves) = (ready.program.step_reads, ready.program.step_moves);
    let first = sim.tick + 1;
    // A transition runs only inside its own window, so the scene time it began at is known even
    // when it plays inside a component that starts later. Rounded, so every frame agrees on it.
    let began = if is_change(call) {
        ((p.time - fx.time) * 1e6).round() / 1e6
    } else {
        call.start
    };
    let mut sent = None;
    let mut before = rock::Before::default();
    let missed = p.raster_cache.missing;
    // Boxes of words move with their text, so those are read again at every tick.
    let still_lists = match header.boxes.is_empty() {
        true => lists::read_lists(p, node, call, header, None)?,
        false => None,
    };
    let models = models::read_models(p, node, call, header)?;
    for tick in first..=target {
        let seconds = tick as f64 / rate;
        let tree = tree_at(p, (began + seconds).max(0.0))?
            .ok_or_else(|| problem(node, "`step` needs the whole document"))?;
        let gone = || problem(node, "its layer is gone at an earlier time");
        let then = find_here(&tree.nodes, &node.id, &p.copies).ok_or_else(gone)?;
        let then = then.as_ref();
        let fx_then = then
            .effects
            .iter()
            .find(|e| e.operation_id == fx.operation_id)
            .unwrap_or(fx);
        let kept = (p.time, p.camera);
        p.time = tree.time;
        p.camera = tree.camera.as_ref().map(|c| c.state);
        let mut frame = frame_of(p, then, fx_then, call, header, (seconds, tick), state);
        let mut views = ProgramViews {
            lists: match header.boxes.is_empty() {
                true => still_lists.clone(),
                false => lists::read_lists(p, then, call, header, Some(&tree))?,
            },
            models: models.clone(),
            ..ProgramViews::default()
        };
        let needs_layer = reads & ((1 << binding::LAYER) | (1 << binding::EDGE)) != 0;
        if needs_layer || reads & (1 << binding::DEPTH) != 0 {
            let layer = draw_own(p, enc, &tree, then, (fx, call))?;
            read_shape(p, enc, then, &layer, reads, &mut views)?;
            views.layer = Some(layer.view);
        }
        if header.shots && reads & (1 << binding::FROM) != 0 {
            let from = draw_shot(p, enc, &tree, then, (fx, call), FROM_SHOT)?;
            views.from = Some(from.view);
        }
        let into = (&mut views, &mut frame);
        read_inputs(
            p,
            enc,
            node,
            call,
            (header, reads, moves),
            Some(&tree),
            into,
        )?;
        let inks = ready.program.step_inks;
        views.inks = store(p).ink_map(&ctx.device, &ctx.queue, enc, &views, inks);
        let canvas = ([p.out_w, p.out_h], p.scene_w);
        let rims = (&views, ready.program.step_rims);
        views.rims = store(p).rims(&ctx.device, &ctx.queue, enc, rims, canvas);
        let steps = header.steps.max(1);
        let seconds = 1.0 / (header.rate * steps as f32);
        let mut letters = None;
        let mut moving = None;
        // What one step of the dots costs.
        let mut cost = 0;
        if flies {
            let solid = header.bumps.solid > 0.0;
            let mut ink = None;
            let count = if let Some(units) = header.units {
                let job = letter_job(p, then, &fx_then.operation_id, units)?;
                let (bind, count, covers) = store(p)
                    .resting_letters(ctx, (header.copies, solid), &job)
                    .map_err(|e| problem(node, e))?;
                letters = Some(bind);
                ink = covers.map(|covers| Solid { covers, rock: None });
                count
            } else {
                tile_count(header, &frame)
            };
            check_count(&ready.program, count).map_err(|e| problem(node, e))?;
            let (floor, walls) = edges_of(p, then, call, header, frame.size);
            let cell = crowd_cell(p.scene_w.max(p.scene_h));
            (frame.shape[3], frame.misc[3]) = (count as f32, header.copies as f32);
            frame.past[0] = cell;
            if let Some(ink) = &mut ink {
                let earlier = (tick > 0).then(|| (began + (tick - 1) as f64 / rate).max(0.0));
                let when = (tick, earlier);
                let on = (node, then);
                ink.rock = rock::read_rock(p, enc, on, call, header, &tree, when, &mut before)?;
            }
            cost = u64::from(count)
                * if ink.is_some() {
                    SOLID_LETTER_COST
                } else if ready.program.crowds || solid {
                    NEIGHBOR_COST
                } else {
                    1
                };
            moving = Some(Moving {
                count,
                seconds,
                cell,
                bumps: header.bumps,
                floor,
                walls,
                ink,
            });
        }
        (p.time, p.camera) = kept;
        views.flow = read_moves(p, enc, node, (fx, call), header, moves, tree.time)?;
        (frame.past[2], frame.past[3]) = (seconds, header.drag);
        for step in 0..steps {
            if let (Some(force), Some(now2), Some(spare2)) =
                (&ready.force, &mut sim.now2, &mut sim.spare2)
            {
                views.was = Some(sim.now.view.clone());
                views.now = views.was.clone();
                views.was2 = Some(now2.view.clone());
                let bind = store(p).bind(&ctx.device, &ctx.queue, &frame, &views);
                let slot = slot(p, node, fx, true);
                draw_full(enc, force, &bind, &spare2.view, slot.as_ref());
                store(p).fluid(&ctx.device).settle(
                    &ctx.device,
                    &ctx.queue,
                    enc,
                    (spare2, now2),
                    (header.swirl, seconds),
                );
            }
            views.was = Some(sim.now.view.clone());
            views.now = views.was.clone();
            views.was2 = sim.now2.as_ref().map(|t| t.view.clone());
            if let Some(step) = &ready.step {
                let bind = store(p).bind(&ctx.device, &ctx.queue, &frame, &views);
                let slot = slot(p, node, fx, true);
                draw_full(enc, step, &bind, &sim.spare.view, slot.as_ref());
                std::mem::swap(&mut sim.now, &mut sim.spare);
            }
            if let (Some(pipe), Some(now2), Some(spare2)) =
                (&ready.step2, &mut sim.now2, &mut sim.spare2)
            {
                views.was = Some(sim.now.view.clone());
                views.now = views.was.clone();
                let bind = store(p).bind(&ctx.device, &ctx.queue, &frame, &views);
                let slot = slot(p, node, fx, true);
                draw_full(enc, pipe, &bind, &spare2.view, slot.as_ref());
                std::mem::swap(now2, spare2);
            }
            // Last, so the dots go by the state and the liquid as they are now.
            if let Some(moving) = &mut moving {
                if let Some(rock) = moving.ink.as_mut().and_then(|ink| ink.rock.as_mut()) {
                    rock.step = 1.0 / steps as f32;
                    rock.to_come = 1.0 - (step + 1) as f32 * rock.step;
                }
                views.was = Some(sim.now.view.clone());
                views.now = views.was.clone();
                views.was2 = sim.now2.as_ref().map(|t| t.view.clone());
                let bind = store(p).bind(&ctx.device, &ctx.queue, &frame, &views);
                let slot = slot(p, node, fx, true);
                store(p).fly(
                    &ctx.device,
                    enc,
                    ready,
                    (&bind, letters.as_ref()),
                    &mut sim,
                    moving,
                    slot.as_ref(),
                );
                work += cost;
                if work >= DOTS_PER_SUBMIT {
                    work = 0;
                    send(p, enc, &mut sent)?;
                }
            }
            store(p).watch.count_step();
        }
        sim.tick = tick;
        let second = (rate.round() as i64).max(1);
        store(p).keep_copy(&ctx.device, enc, &mut sim, second);
        if (tick - first + 1) % STEPS_PER_SUBMIT == 0 {
            work = 0;
            send(p, enc, &mut sent)?;
        }
    }
    let dots = sim.flock.as_ref().map(|dots| &dots.now);
    let state = State {
        now: sim.now.view.clone(),
        now2: sim.now2.as_ref().map(|t| t.view.clone()),
        dots: dots.map(|dots| store(p).shown_dots(&ctx.device, dots)),
    };
    // A clip that was not ready would stay wrong in the state for good.
    if p.raster_cache.missing == missed {
        store(p).put_sim(key, sim);
    }
    Ok(state)
}

/// Draws the change between two shots where the incoming layer stands in the stack.
pub(super) fn run_change(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    node: &RenderNode,
    index: usize,
    dest: &RenderTarget,
    clip: ClipRegion,
) -> Result<(), RenderError> {
    let fx = &node.effects[index];
    let Some(call) = &fx.program else {
        return Ok(());
    };
    let tree =
        tree_now(p)?.ok_or_else(|| problem(node, "a transition needs the whole document"))?;
    let to = draw_shot(p, enc, &tree, node, (fx, call), TO_SHOT)?;
    let out = RenderTarget::new(
        &p.ctx.device,
        p.out_w,
        p.out_h,
        p.pool.format,
        "program-change",
    );
    run(p, enc, node, (fx, call), &to, dest, &out)?;
    composite_quad(
        p.ctx,
        enc,
        &out.view,
        dest,
        &p.pool.alt,
        fullscreen_quad_mvp(),
        1.0,
        "normal",
        None,
        clip,
        true,
        false,
        p.color_space,
        p.out_w,
        p.out_h,
    );
    Ok(())
}

/// The fewest rays for a pixel on an edge of a place, its first one counted, when the moments of a
/// frame share them.
const EDGE_RAYS: u32 = 6;

/// How many more rays a pixel on an edge gets, and the number of its first ray. While the shutter
/// is open the moments share the rays: each sends its own through another part of the pixel.
fn edge_rays(moment: Option<(u32, u32)>) -> [f32; 2] {
    let Some((nth, of)) = moment else {
        return [EDGE_RAYS as f32, 0.0];
    };
    let each = EDGE_RAYS.div_ceil(of.max(1));
    [(each - 1) as f32, (nth * each) as f32]
}

/// The eye of a place in a scene without a camera: straight on, `//! lens` pixels away.
fn usual_eye(header: &Header, scene_h: f32) -> CameraState {
    let mut eye = CameraState::default();
    if header.lens > 0.0 {
        eye.fov_deg = 2.0 * f64::from(scene_h * 0.5 / header.lens).atan().to_degrees();
    }
    eye
}

/// Runs one program effect: reads `cur` (the layer with the effects before this one) and writes
/// the result into `out`.
pub(super) fn run(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    node: &RenderNode,
    (fx, call): (&EvaluatedEffect, &ProgramCall),
    cur: &RenderTarget,
    backdrop: &RenderTarget,
    out: &RenderTarget,
) -> Result<(), RenderError> {
    let (ctx, format) = (p.ctx, p.pool.format);
    let (device, queue) = (&ctx.device, &ctx.queue);
    let ready = store(p)
        .ready(device, &call.code, format)
        .map_err(|e| problem(node, e))?;
    let program = &ready.program;
    let header = &program.header;
    let (reads, moves) = (program.draw_reads, program.draw_moves);

    // The state's size comes from the scene, so a preview and a final render hold the same one.
    let long = p.scene_w.max(p.scene_h);
    let side = (long * header.scale).clamp(STATE_SIDES.0, STATE_SIDES.1) / long;
    let state = (
        ((p.scene_w * side).round() as u32).max(1),
        ((p.scene_h * side).round() as u32).max(1),
    );
    let tick = (fx.time * f64::from(header.rate) + 1e-6).floor() as i64;
    let mut frame = frame_of(p, node, fx, call, header, (fx.time, tick), state);
    let now = match header.boxes.is_empty() {
        true => None,
        false => tree_now(p)?,
    };
    let mut views = ProgramViews {
        layer: Some(cur.view.clone()),
        lists: lists::read_lists(p, node, call, header, now.as_deref())?,
        models: models::read_models(p, node, call, header)?,
        ..ProgramViews::default()
    };
    let mut dots = None;
    if program.has_step || program.has_fly {
        let state = as_written(p, node, |p| {
            run_steps(p, enc, node, (fx, call), &ready, state, tick)
        })?;
        views.was = Some(state.now.clone());
        views.now = Some(state.now);
        views.was2 = state.now2;
        dots = state.dots;
    }
    if reads & (1 << binding::BEHIND) != 0 {
        let copy = RenderTarget::new(device, p.out_w, p.out_h, format, "program-behind");
        copy_rt(enc, backdrop, &copy);
        views.behind = Some(copy.view);
    }
    if reads & (1 << binding::PAST) != 0 {
        let into = (&mut views, &mut frame);
        as_written(p, node, |p| {
            past::read_past(p, enc, node, (fx, call), program, into)
        })?;
    }
    read_shape(p, enc, node, cur, reads, &mut views)?;
    let from = if header.shots && reads & (1 << binding::FROM) != 0 {
        let tree =
            tree_now(p)?.ok_or_else(|| problem(node, "a transition needs the whole document"))?;
        Some(draw_shot(p, enc, &tree, node, (fx, call), FROM_SHOT)?)
    } else {
        None
    };
    views.from = from.as_ref().map(|from| from.view.clone());
    if !header.inputs.is_empty() {
        let tree = tree_now(p)?;
        let into = (&mut views, &mut frame);
        read_inputs(
            p,
            enc,
            node,
            call,
            (header, reads, moves),
            tree.as_deref(),
            into,
        )?;
    }

    if !is_change(call) && !header.world && place(node, p).flat {
        clear_rt(enc, out);
        return Ok(());
    }
    let into = (&mut views, &mut frame);
    around::read_around(p, enc, node, (fx, call), program, into)?;
    views.flow = as_written(p, node, |p| {
        read_moves(p, enc, node, (fx, call), header, moves, p.time)
    })?;
    views.inks = store(p).ink_map(device, queue, enc, &views, program.draw_inks);
    let canvas = ([p.out_w, p.out_h], p.scene_w);
    views.rims = store(p).rims(device, queue, enc, (&views, program.draw_rims), canvas);

    if let Some(pipes) = &ready.world {
        let camera = p.looked.unwrap_or_else(|| usual_eye(header, p.scene_h));
        let eye = worlds::looking(p, &camera);
        let cards = p.cards.clone();
        let rays = edge_rays(p.shutter.map(|moment| (moment.nth, moment.of)));
        let slot = slot(p, node, fx, false);
        let seen = (&frame, &views);
        let mut made = store(p).draw_world(
            ctx,
            enc,
            pipes,
            seen,
            eye,
            cards.as_deref(),
            rays,
            out,
            slot.as_ref(),
        );
        store(p).tell_distance(ctx, enc, &made)?;
        if let Some(lens) = camera_lens(&camera, f64::from(p.scene_h)) {
            let linear = frame.misc[2] > 0.5;
            // The same for the lens: the moments together make its blur smooth.
            let (looks, turn) = match p.shutter {
                Some(_) => (16.0, (p.time * 977.0).fract() as f32),
                None => (64.0, 0.0),
            };
            store(p).through_lens(
                device,
                enc,
                &mut made,
                lens,
                (frame.misc[1], [looks, turn], linear),
                out,
            );
        }
        p.world = Some(Rc::new(made));
        return Ok(());
    }
    if let Some(paint) = &ready.paint {
        // When the scene draws this frame several times, those looks already blur it.
        if header.open > 0.0 && p.shutter.is_none() {
            frame.size[2] = shutter_of(p, node, header);
        }
        let bind = store(p).bind(device, queue, &frame, &views);
        let slot = slot(p, node, fx, false);
        draw_full(enc, paint, &bind, &out.view, slot.as_ref());
        return Ok(());
    }
    frame.misc[3] = header.copies as f32;
    if program.has_fly {
        frame.past[2] = 1.0 / (header.rate * header.steps.max(1) as f32);
    }
    let mut letters = None;
    let draw = if let Some(units) = header.units {
        let job = letter_job(p, node, &fx.operation_id, units)?;
        letters = store(p)
            .letters(ctx, enc, &ready, &mut frame, &views, &job, dots.as_ref())
            .map_err(|e| problem(node, e))?;
        (0, letters.as_ref().map_or(0, |l| l.1))
    } else if program.has_scatter {
        let dots = tile_count(header, &frame);
        frame.shape[3] = dots as f32;
        (0, dots * header.copies)
    } else {
        views.layer = Some(store(p).with_mips(device, queue, enc, cur, format));
        if let Some(from) = &from {
            views.from = Some(store(p).with_mips(device, queue, enc, from, format));
        }
        (header.grid, header.copies)
    };
    let corners = store(p).corners(device, draw.0);
    let draw = (&corners, draw.1);
    let letters = (letters.as_ref().map(|l| &l.0), dots.as_ref());
    let top =
        (header.keep).then(|| RenderTarget::new(device, p.out_w, p.out_h, format, "program-top"));
    let into = top.as_ref().unwrap_or(out);
    if ready.stage.is_some() {
        let job = StageJob {
            ready: &ready,
            frame: &frame,
            views: &views,
            letters: letters.0,
            dots: letters.1,
            draw,
            who: ((&node.id, &node.name), &fx.operation_id),
            scene_h: p.scene_h,
            open: shutter_of(p, node, header),
        };
        store(p)
            .draw_stage(ctx, enc, &job, into, format)
            .map_err(|e| problem(node, e))?;
    } else {
        // A pass that draws nothing may not tell its time.
        let slot = (draw.1 > 0).then(|| slot(p, node, fx, false)).flatten();
        let bind = store(p).bind(device, queue, &frame, &views);
        let slot = slot.as_ref();
        draw_solid(
            device, enc, &ready, &bind, letters, into, format, draw, slot,
        );
    }
    let Some(top) = top else {
        return Ok(());
    };
    copy_rt(enc, cur, out);
    composite_quad(
        ctx,
        enc,
        &top.view,
        out,
        &p.pool.alt,
        fullscreen_quad_mvp(),
        1.0,
        "normal",
        None,
        ClipRegion::default(),
        true,
        false,
        p.color_space,
        p.out_w,
        p.out_h,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_moments_of_a_frame_share_the_rays_of_an_edge() {
        assert_eq!(super::edge_rays(None), [super::EDGE_RAYS as f32, 0.0]);
        for of in 1..=32 {
            let mut next = 0.0;
            for nth in 0..of {
                let [more, first] = super::edge_rays(Some((nth, of)));
                assert_eq!(
                    first, next,
                    "moment {nth} of {of} goes on where the last stopped"
                );
                next = first + more + 1.0;
            }
            assert!(next >= super::EDGE_RAYS as f32, "{of} moments: {next}");
        }
    }
}
