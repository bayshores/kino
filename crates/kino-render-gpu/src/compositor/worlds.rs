//! Drawn places with depth (`fn solid`) among the other layers: the scene's camera looks into them,
//! layers stand in them, and what is nearer hides what is farther.

use kino_geom::camera::{camera_focal_distance, camera_view_matrix};

use super::*;
use crate::program_gpu::{Cards, Looking, MAX_CARDS, WorldCard};

/// Whether a program draws a place in place of this layer.
pub(super) fn is_world(node: &RenderNode) -> bool {
    let mut calls = node.effects.iter().filter_map(|fx| fx.program.as_ref());
    calls.any(|call| kino_program::is_place(&call.code))
}

/// The eye of `cam` in the scene's own pixels.
pub(super) fn looking(p: &NodePassCtx<'_>, cam: &CameraState) -> Looking {
    let (w, h) = (f64::from(p.scene_w), f64::from(p.scene_h));
    let far = camera_focal_distance(h, cam.fov_deg);
    let view = camera_view_matrix(&CameraState { laid: None, ..*cam }, w, h);
    // What moves one to the right in front of the eye, one down and one ahead.
    let row = |i: usize| -> [f32; 4] {
        std::array::from_fn(|col| {
            if col < 3 {
                view.cols[col][i] as f32
            } else {
                0.0
            }
        })
    };
    Looking {
        eye: [
            (w * 0.5 + cam.x) as f32,
            (h * 0.5 + cam.y) as f32,
            (cam.z - far) as f32,
            far as f32,
        ],
        right: row(0),
        down: row(1),
        ahead: row(2),
    }
}

/// The layer alone, facing the eye, as large as the frame allows. Its box starts in the frame's
/// top left corner.
pub(super) fn faced(p: &NodePassCtx<'_>, node: &RenderNode) -> (RenderNode, [f32; 2]) {
    let (w, h) = (
        node.transform.width.max(1.0),
        node.transform.height.max(1.0),
    );
    let (scene_w, scene_h) = (f64::from(p.scene_w), f64::from(p.scene_h));
    let scale = (scene_w / w).min(scene_h / h);
    let mut own = node.clone();
    own.flat = true;
    own.stand = None;
    own.blend_mode = "normal".to_string();
    own.opacity = 1.0;
    own.transform.tilt_state = None;
    own.transform.has_tilt = false;
    own.transform.world_z = 0.0;
    own.transform.local_matrix = Affine2D::scale(scale, scale);
    let own = retransform_node_subtree(&own, Affine2D::IDENTITY);
    (
        own,
        [(w * scale / scene_w) as f32, (h * scale / scene_h) as f32],
    )
}

/// The pictures of the layers that stand in a place, for its shadows and mirrors.
pub(super) fn cards_of(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    standing: &[&RenderNode],
) -> Result<Option<Rc<Cards>>, RenderError> {
    let standing = &standing[..standing.len().min(MAX_CARDS)];
    if standing.is_empty() {
        return Ok(None);
    }
    let format = p.pool.format;
    // Half the frame is enough for a shadow or a reflection.
    let size = [
        (p.out_w / 2).max(1),
        (p.out_h / 2).max(1),
        standing.len() as u32,
    ];
    let ctx = p.ctx;
    let array = programs::store(p).card_pictures(&ctx.device, size, format);
    let mut cards = Vec::with_capacity(standing.len());
    let kept = (p.camera.take(), p.world.take());
    for (at, node) in standing.iter().enumerate() {
        let (own, shown) = faced(p, node);
        let picture = RenderTarget::new(&p.ctx.device, p.out_w, p.out_h, format, "kino-standing");
        clear_rt(enc, &picture);
        let drawn = render_node_into(p, enc, &own, &picture, ClipRegion::default());
        if let Err(problem) = drawn {
            (p.camera, p.world) = kept;
            return Err(problem);
        }
        programs::store(p).keep_card(ctx, enc, &picture, (&array, at as u32), size);
        let card = node.card();
        let part = |v: [f64; 4], times: f64, last: f64| -> [f32; 4] {
            let [x, y, z, _] = card.model.transform_vec4(v);
            [x * times, y * times, z * times, last].map(|n| n as f32)
        };
        cards.push(WorldCard {
            corner: part([0.0, 0.0, 0.0, 1.0], 1.0, node.opacity),
            right: part([1.0, 0.0, 0.0, 0.0], card.width, 0.0),
            down: part([0.0, 1.0, 0.0, 0.0], card.height, 0.0),
            shown: [0.0, 0.0, shown[0], shown[1]],
        });
    }
    (p.camera, p.world) = kept;
    Ok(Some(Rc::new(Cards {
        cards,
        pictures: array.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        }),
    })))
}

/// Whether how a layer looks depends on the picture behind it.
fn mixes(p: &mut NodePassCtx<'_>, node: &RenderNode) -> bool {
    !is_normal_blend(&node.blend_mode)
        || node.background_blur.as_ref().is_some_and(|b| b.enabled)
        || node.glass.as_ref().is_some_and(|g| g.enabled)
        || node.material.is_some()
        || programs::reads_behind(p, node)
        || node.children.iter().any(|child| mixes(p, child))
}

/// Draws a layer, or a nested place, with what is nearer in the drawn place in front of it.
pub(super) fn draw_hidden(
    p: &mut NodePassCtx<'_>,
    enc: &mut wgpu::CommandEncoder,
    node: &RenderNode,
    dest: &RenderTarget,
    clip: ClipRegion,
) -> Result<(), RenderError> {
    let Some(world) = p.world.take() else {
        return render_node_into(p, enc, node, dest, clip);
    };
    let kept = RenderTarget::new(
        &p.ctx.device,
        dest.width,
        dest.height,
        dest.texture.format(),
        "kino-in-front",
    );
    copy_rt(enc, dest, &kept);
    // Drawn alone first when it does not depend on what is behind it, so that the place's light
    // and haze change the layer and nothing else.
    let alone = (!mixes(p, node)).then(|| {
        let alone = RenderTarget::new(
            &p.ctx.device,
            dest.width,
            dest.height,
            dest.texture.format(),
            "kino-alone",
        );
        clear_rt(enc, &alone);
        alone
    });
    let drawn = render_node_into(p, enc, node, alone.as_ref().unwrap_or(dest), clip);
    let model = node.card().model;
    let along = |v: [f64; 4]| {
        let [x, y, z, _] = model.transform_vec4(v);
        [x, y, z]
    };
    let (a, b) = (along([1.0, 0.0, 0.0, 0.0]), along([0.0, 1.0, 0.0, 0.0]));
    let facing = [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    let long = facing.iter().map(|x| x * x).sum::<f64>().sqrt().max(1e-12);
    let plane = (
        along([0.0, 0.0, 0.0, 1.0]).map(|x| x as f32),
        facing.map(|x| (x / long) as f32),
    );
    let (ctx, scale) = (p.ctx, p.out_w as f32 / p.scene_w);
    if let Some(alone) = &alone {
        programs::store(p).put_into(&ctx.device, enc, &world, plane, (alone, dest));
    }
    programs::store(p).hide_behind(&ctx.device, enc, &world, plane, scale, (&kept, dest));
    p.world = Some(world);
    drawn
}

/// Straight down is looked at through a lens this narrow, in degrees, so the middle pixel is it.
const DOWN_FOV: f64 = 2.0;
/// Where the look down begins when the camera is under the ground there, in scene pixels.
const FROM_HIGH: f64 = 6000.0;
/// Pixels on a side of the picture that only measures a distance.
const ASKED: u32 = 16;

impl GpuCompositor {
    /// The `y` of the ground of a drawn place at `x`, `z`: the first thing under the scene's
    /// camera there, so a roof over the camera does not count. The highest one there when the camera is
    /// under the ground, and nothing when there is none.
    pub fn ground_under(
        &mut self,
        doc: &Document,
        scene_id: &str,
        layer_id: &str,
        time: f64,
        [x, z]: [f64; 2],
        external: Option<&dyn ExternalLayerSource>,
    ) -> Result<Option<f64>, RenderError> {
        let opts = only_the_place(layer_id);
        let shot = Shot::of(doc, scene_id, &opts, &self.fonts)?;
        let mut tree = shot.tree(time, &opts, &self.fonts)?;
        let eye = tree.camera.as_ref().map_or(0.0, |c| c.state.y);
        for y in [eye, eye - FROM_HIGH] {
            let far = camera_focal_distance(tree.height, DOWN_FOV);
            tree.camera = Some(kino_anim::RenderCamera {
                steps: None,
                id: String::new(),
                state: CameraState {
                    x: x - tree.width * 0.5,
                    y,
                    z: z + far,
                    tilt_deg: -90.0,
                    fov_deg: DOWN_FOV,
                    ..Default::default()
                },
            });
            let told = self.distance_ahead(&shot, &tree, external)?;
            if let Some(deep) = told {
                return Ok(Some(tree.height * 0.5 + y + deep));
            }
        }
        Ok(None)
    }

    /// How far it is from a point to the first solid thing of a drawn place along a direction, for
    /// each point and direction.
    pub fn solids_ahead(
        &mut self,
        doc: &Document,
        [scene_id, layer_id]: [&str; 2],
        time: f64,
        rays: &[[[f64; 3]; 2]],
        external: Option<&dyn ExternalLayerSource>,
    ) -> Result<Vec<Option<f64>>, RenderError> {
        let opts = only_the_place(layer_id);
        let shot = Shot::of(doc, scene_id, &opts, &self.fonts)?;
        let mut tree = shot.tree(time, &opts, &self.fonts)?;
        let mut met = Vec::with_capacity(rays.len());
        for [from, way] in rays {
            let [pan, tilt] = kino_geom::room::looking_along(*way, 0.0);
            tree.camera = Some(kino_anim::RenderCamera {
                steps: None,
                id: String::new(),
                state: CameraState {
                    x: from[0] - tree.width * 0.5,
                    y: from[1] - tree.height * 0.5,
                    z: from[2] + camera_focal_distance(tree.height, DOWN_FOV),
                    pan_deg: pan,
                    tilt_deg: tilt,
                    fov_deg: DOWN_FOV,
                    ..Default::default()
                },
            });
            met.push(self.distance_ahead(&shot, &tree, external)?);
        }
        Ok(met)
    }

    /// How far it is to what the middle of the picture shows.
    fn distance_ahead(
        &mut self,
        shot: &Shot<'_>,
        tree: &kino_anim::RenderTree,
        external: Option<&dyn ExternalLayerSource>,
    ) -> Result<Option<f64>, RenderError> {
        let opts = RenderFrameOptions {
            include_finish: false,
            ..Default::default()
        };
        self.ensure_targets(ASKED, ASKED, ColorSpace::Srgb);
        self.shutter = None;
        let device = self.ctx.device.clone();
        (self.programs)
            .get_or_insert_with(|| ProgramStore::new(&device))
            .ask_distance();
        self.watched(|this| {
            this.render_single_tree(
                tree,
                ASKED,
                ASKED,
                &opts,
                external,
                Some(shot),
                None,
                Part::Frame,
            )?;
            Ok(())
        })?;
        let told = self.programs.as_mut().and_then(ProgramStore::told_distance);
        Ok(told.map(f64::from))
    }
}

/// How to draw one place alone, only to measure a distance in it.
fn only_the_place(layer_id: &str) -> RenderFrameOptions {
    RenderFrameOptions {
        width: Some(ASKED),
        height: Some(ASKED),
        solo: Some(vec![layer_id.to_string()]),
        include_finish: false,
        ..Default::default()
    }
}
