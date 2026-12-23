//! What a program reads past the canvas. A layer is drawn on the canvas only, so a picture larger
//! than it ends there; one that is read past its edge is drawn once more on a larger canvas around
//! the same middle, with the same pixels.

use kino_geom::camera::{CAMERA_DEFAULT_FOV_DEG, CAMERA_MAX_FOV_DEG};
use kino_program::LEAVING;

use super::*;

/// How many times the canvas's width and height the larger canvas may be. A few steps, so a layer
/// that grows keeps the same working pictures for a while.
const STEPS: [f64; 9] = [1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 6.0, 8.0];
/// The most pixels it takes, in canvases: a larger one is less sharp.
const MOST_CANVASES: f64 = 4.0;

/// The larger canvas everything is drawn on right now.
pub(in crate::compositor) struct Around {
    /// How many times the canvas it is, across and down.
    wide: [f64; 2],
    /// How far the scene moves to stay in its middle, in scene units.
    pad: [f64; 2],
    /// The nested scene whose canvas it is.
    inside: Option<String>,
}

impl Around {
    /// The scene as this canvas shows it.
    pub(super) fn seen(&self, mut tree: RenderTree) -> RenderTree {
        let Some(id) = &self.inside else {
            tree.nodes.iter_mut().for_each(|node| self.shift(node));
            if let Some(camera) = &mut tree.camera {
                camera.state = self.through(camera.state);
            }
            return tree;
        };
        if let Some(scene) = find_mut(&mut tree.nodes, id) {
            scene.children.iter_mut().for_each(|node| self.shift(node));
            if let Some(lens) = &mut scene.lens {
                lens.state = self.through(lens.state);
            }
        }
        tree
    }

    /// Tells one larger canvas from another of the same size.
    pub(super) fn key(&self) -> [u64; 2] {
        self.wide.map(f64::to_bits)
    }

    fn shift(&self, node: &mut RenderNode) {
        let [x, y] = self.pad;
        let world = &mut node.transform.world_matrix;
        *world = Affine2D::translate(x, y).multiply(*world);
        if let Some(bounds) = &mut node.world_bounds {
            (bounds.x, bounds.y) = (bounds.x + x, bounds.y + y);
        }
        if let Some(mask) = &mut node.mask {
            self.shift(&mut mask.mask_node);
        }
        // What a nested scene's own camera sees stands in that scene.
        if node.lens.is_none() {
            node.children.iter_mut().for_each(|child| self.shift(child));
        }
    }

    /// The same eye with a wider look: it stands as far from the scene as it did.
    fn through(&self, mut camera: CameraState) -> CameraState {
        let half = (camera.fov_deg * 0.5).to_radians().tan() * self.wide[1];
        camera.fov_deg = 2.0 * half.atan().to_degrees();
        // The blur of its lens is counted in heights of the canvas.
        camera.aperture_fstop *= self.wide[1];
        let [x, y] = self.pad;
        camera.laid = camera.laid.map(|laid| {
            let back = Mat4::translate(-x, -y, 0.0);
            Mat4::translate(x, y, 0.0).multiply(laid).multiply(back)
        });
        camera
    }
}

fn find_mut<'n>(nodes: &'n mut [RenderNode], id: &str) -> Option<&'n mut RenderNode> {
    nodes.iter_mut().find_map(|node| {
        if node.id == id {
            return Some(node);
        }
        find_mut(&mut node.children, id)
    })
}

/// How many canvases wide and high one has to be around the same middle to hold the box.
fn needed(to_canvas: &Warp) -> [f64; 2] {
    let mut most = [0.0_f64; 2];
    for (u, v) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
        let at = |row: usize| {
            f64::from(to_canvas[0][row]) * u
                + f64::from(to_canvas[1][row]) * v
                + f64::from(to_canvas[2][row])
        };
        let far = at(2);
        for (axis, most) in most.iter_mut().enumerate() {
            // A corner behind the eye is as far away as can be.
            let off = if far > 1e-5 { at(axis) / far } else { 1e6 };
            *most = most.max((off - 0.5).abs() * 2.0);
        }
    }
    most
}

/// The same for the boxes of a shot's layers and what is in them.
fn needed_by(p: &NodePassCtx<'_>, nodes: &[RenderNode]) -> [f64; 2] {
    let mut most = [0.0_f64; 2];
    for node in nodes.iter().filter(|node| node.visible) {
        let inner = match node.lens {
            Some(_) => [0.0; 2],
            None => needed_by(p, &node.children),
        };
        let own = needed(&place(node, p).to_canvas);
        most = std::array::from_fn(|axis| most[axis].max(own[axis]).max(inner[axis]));
    }
    most
}

/// Draws the pictures the program reads past the canvas and that go on there, and tells it where
/// they are.
pub(super) fn read_around(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    node: &RenderNode,
    (fx, call): (&EvaluatedEffect, &ProgramCall),
    program: &Program,
    (views, frame): (&mut ProgramViews, &mut ProgramFrame),
) -> Result<(), RenderError> {
    // On the larger canvas nothing lies past it.
    if program.roams == 0 || p.around.is_some() || p.program_depth >= MAX_NESTING {
        return Ok(());
    }
    let Some(tree) = tree_now(p)? else {
        return Ok(());
    };
    let header = &program.header;
    let side_of = |source: usize| match source {
        0 if is_change(call) => Some(TO_SHOT),
        LEAVING => Some(FROM_SHOT),
        _ => None,
    };
    // Half a pixel of a box that ends with the canvas is no picture.
    let edge = [p.out_w, p.out_h].map(|side| 1.0 + 2.0 / f64::from(side));
    let mut wanted = Vec::new();
    let mut most = [1.0_f64; 2];
    for source in (0..=LEAVING).filter(|source| program.roams & (1 << source) != 0) {
        let need = match (side_of(source), source) {
            (Some(side), _) => needed_by(p, &shot_nodes(&tree, node, (fx, call), side)?),
            (None, 0) => needed(&frame.to_canvas),
            (None, input) if views.inputs[input - 1].is_none() => continue,
            (None, input) => needed(&frame.in_canvas[input - 1]),
        };
        if need[0] > edge[0] || need[1] > edge[1] {
            wanted.push(source);
            most = std::array::from_fn(|axis| most[axis].max(need[axis]));
        }
    }
    if wanted.is_empty() {
        return Ok(());
    }

    let canvas = [p.out_w, p.out_h].map(f64::from);
    let scene = [p.scene_w, p.scene_h].map(f64::from);
    let mut wide: [f64; 2] = std::array::from_fn(|axis| {
        let enough = STEPS.iter().find(|step| **step >= most[axis]);
        let step = enough.copied().unwrap_or(STEPS[STEPS.len() - 1]);
        if most[axis] > edge[axis] { step } else { 1.0 }
    });
    if let Some(eye) = camera_of(p, Some(&tree)) {
        // No eye looks wider than this.
        let half = |degrees: f64| (degrees * 0.5).to_radians().tan();
        let usual = if eye.fov_deg.is_finite() {
            eye.fov_deg
        } else {
            CAMERA_DEFAULT_FOV_DEG
        };
        wide[1] = wide[1].min((half(CAMERA_MAX_FOV_DEG) / half(usual)).max(1.0));
    }
    let side = f64::from(p.ctx.device.limits().max_texture_dimension_2d);
    let sharp = (MOST_CANVASES / (wide[0] * wide[1]))
        .min(MOST_CLOSE_PIXELS / (canvas[0] * canvas[1] * wide[0] * wide[1]))
        .sqrt()
        .min(side / (canvas[0] * wide[0]).max(canvas[1] * wide[1]))
        .min(1.0);
    let [out_w, out_h]: [u32; 2] = std::array::from_fn(|axis| {
        if sharp < 1.0 {
            return (canvas[axis] * wide[axis] * sharp).round().max(1.0) as u32;
        }
        // As many whole pixels on both sides, so each one is the same as on the canvas.
        let more = (canvas[axis] * (wide[axis] - 1.0) * 0.5).ceil();
        (canvas[axis] + 2.0 * more) as u32
    });
    let wide = [
        f64::from(out_w) / (canvas[0] * sharp),
        f64::from(out_h) / (canvas[1] * sharp),
    ];
    let around = Rc::new(Around {
        wide,
        pad: std::array::from_fn(|axis| scene[axis] * (wide[axis] - 1.0) * 0.5),
        inside: p.inside.clone(),
    });
    let tree = Rc::new(around.seen((*tree).clone()));

    let pool = store(p).around.take();
    let pool = pool.filter(|pool| {
        (pool.width, pool.height, pool.color_space) == (out_w, out_h, p.color_space)
    });
    let pool = pool
        .unwrap_or_else(|| Box::new(TargetPool::new(&p.ctx.device, out_w, out_h, p.color_space)));
    let camera = p.camera.map(|camera| around.through(camera));
    let drawn: Result<Vec<RenderTarget>, RenderError> = {
        let mut larger = NodePassCtx {
            raster_cache: &mut *p.raster_cache,
            lut_cache: &mut *p.lut_cache,
            programs: &mut *p.programs,
            pool: &pool,
            out_w,
            out_h,
            scene_w: (scene[0] * wide[0]) as f32,
            scene_h: (scene[1] * wide[1]) as f32,
            raster_scale: (p.raster_scale * sharp as f32).max(0.1),
            camera,
            taken: p.taken.clone(),
            copies: p.copies.clone(),
            tree_now: Some(tree.clone()),
            inside: p.inside.clone(),
            around: Some(around.clone()),
            looked: p.looked,
            world: None,
            cards: None,
            ..*p
        };
        let p = &mut larger;
        let draw = |source: &usize| match (side_of(*source), *source) {
            (Some(side), _) => draw_shot(p, enc, &tree, node, (fx, call), side),
            (None, 0) => {
                let mut own = node.clone();
                around.shift(&mut own);
                draw_layer(p, enc, &tree, &own, Some(&fx.operation_id))
            }
            (None, input) => {
                let name = &header.inputs[input - 1].name;
                let found = input_layer(node, call, name, Some(&tree), &p.copies)?;
                draw_layer(p, enc, &tree, &found, None)
            }
        };
        wanted.iter().map(draw).collect()
    };
    store(p).around = Some(pool);
    let drawn = drawn?;
    for (at, source) in wanted.iter().enumerate() {
        frame.times[*source][3] = at as f32 + 1.0;
    }
    [frame.reach[2], frame.reach[3]] = wide.map(|wide| (1.0 / wide) as f32);
    views.around = Some(crate::program_gpu::stacked(&p.ctx.device, enc, &drawn));
    Ok(())
}
