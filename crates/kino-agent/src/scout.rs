//! `look {mode:"variants", cameras:true}`: places to film a drawn or built place from. It finds what
//! is there by looking out of the cameras the scene has, stands at many random spots around those
//! things, draws each, and shows the ones that differ most. `shoot {shots:[{spot:"S3"}]}` films
//! from them. The random draw is the project's own, so two films of one place get other spots.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kino_anim::{RenderTreeOptions, build_render_tree};
use kino_geom::camera::CameraState;
use kino_geom::room::{eye_of, looking_along};
use kino_render_gpu::look::{compose_sheet, render_single_frame};
use kino_render_gpu::{CompositorFrameRenderer, GpuCompositor, RenderFrameOptions};
use kino_schema::{Document, Layer, LayerType, Scene, create_layer_with_id};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::AgentService;
use crate::explore::{
    Drawn, GRID, KeptTry, Sheet, bad, flat, keep_sheet, most_different_first, read_sheets,
    sheet_plan, sheets_file,
};
use crate::look::cache_picture;
use crate::look_frames::tile;
use crate::numbers::round;
use crate::program_prints::{apart, features};
use crate::shoot_op::View;
use crate::stage_media::StageMedia;
use crate::stage_op::is_drawn_place;
use crate::types::{AgentError, ToolResponse};

type Vec3 = [f64; 3];

/// With the picture as it is now, a sheet of four by three.
const SHOWN: usize = 11;
const SHOWN_MOST: usize = 24;
/// Spots drawn for each one shown.
const TRIED_EACH: usize = 4;
const TILE: u32 = 360;
/// Tests get longer: a machine that draws without a graphics card is slow.
const DRAW_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 180 } else { 20 });
/// Cameras of the scene that are looked out of to find what is there.
const OUTLOOKS: usize = 6;
/// Where in the frame they look, as shares of its half width and height.
const RAYS: [[f64; 2]; 9] = [
    [0.0, 0.0],
    [-0.75, 0.0],
    [0.75, 0.0],
    [0.0, -0.6],
    [0.0, 0.6],
    [-0.4, 0.35],
    [0.4, 0.35],
    [-0.4, -0.35],
    [0.4, -0.35],
];
/// How near and how far a spot is, as shares of how far the scene's own camera is.
const NEAR_FAR: [f64; 2] = [0.12, 2.2];
const LENSES: [f64; 2] = [16.0, 85.0];
/// Least and most degrees above what it looks at.
const HEIGHTS: [f64; 2] = [-4.0, 84.0];
/// Around layers alone the spots stay this many degrees to either side of the camera's own view.
const SIDEWAYS: f64 = 65.0;
/// Where the way out from a thing begins, off its surface, and how much of the way back to it has to
/// be free, as shares of how far the spot is.
const SKIN: f64 = 0.03;
const CLEAR: f64 = 0.8;
/// A picture with less in it than this share of the middle one is a wall or a patch of sky.
const BARE: f32 = 0.6;
/// Camera sheets of a project that `shoot` can film from: a film has several places.
const SHEETS: usize = 12;

fn spot_key(project_id: &str) -> String {
    format!("{project_id}-spots")
}

/// Finds a spot of the project's camera sheets by its code: "S3" of the newest, "2/S3" of sheet 2.
pub(crate) fn spots(data_dir: &Path, project_id: &str) -> impl Fn(&str) -> Result<View, String> {
    let sheets = read_sheets(&sheets_file(data_dir, &spot_key(project_id)));
    move |code: &str| {
        let (sheet, code) = match code.trim().split_once('/') {
            Some((n, code)) => (Some(n.trim()), code.trim()),
            None => (None, code.trim()),
        };
        let mut from = sheets.iter().rev();
        let sheet = from.find(|s| sheet.is_none_or(|n| s.sheet.to_string() == n));
        let sheet = sheet.ok_or(
            "No such camera sheet is kept: look {mode:\"variants\", cameras:true} makes one, or give eye and look.",
        )?;
        let mut kept = sheet.variants.iter();
        let kept = kept.find(|v| v.variant.eq_ignore_ascii_case(code));
        let kept = kept.ok_or_else(|| {
            format!(
                "Camera sheet {} has no \"{code}\". It has S1 to S{}.",
                sheet.sheet,
                sheet.variants.len()
            )
        })?;
        serde_json::from_value(kept.op.clone()).map_err(|e| e.to_string())
    }
}

/// Numbers from 0 to 1 that look random and are the same for the same words.
struct Dice(u64);

impl Dice {
    fn of(words: &str) -> Self {
        let digest = Sha256::digest(words);
        Self(
            digest
                .iter()
                .take(8)
                .fold(0, |all, b| all << 8 | u64::from(*b)),
        )
    }

    fn roll(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) >> 11) as f64 / (1_u64 << 53) as f64
    }

    fn between(&mut self, [low, high]: [f64; 2]) -> f64 {
        low + (high - low) * self.roll()
    }

    /// As many near the low end as near the high one, counted in doublings.
    fn doubling(&mut self, [low, high]: [f64; 2]) -> f64 {
        self.between([low.ln(), high.ln()]).exp()
    }
}

fn plus(a: Vec3, b: Vec3, times: f64) -> Vec3 {
    [0, 1, 2].map(|i| a[i] + b[i] * times)
}

fn long(a: Vec3) -> f64 {
    a.iter().map(|v| v * v).sum::<f64>().sqrt()
}

/// A camera's right, down and ahead in the scene, without its roll.
fn axes(pan: f64, tilt: f64) -> [Vec3; 3] {
    let ((sp, cp), (st, ct)) = (pan.to_radians().sin_cos(), tilt.to_radians().sin_cos());
    [
        [cp, 0.0, -sp],
        [sp * st, ct, cp * st],
        [sp * ct, -st, cp * ct],
    ]
}

/// What the sheet looks at, and how far from it the scene's own camera is.
struct Things {
    at: Vec<Vec3>,
    far: f64,
    /// The way the scene's own camera looks, when spots have to stay on its side.
    side: Option<f64>,
}

struct Job {
    media: StageMedia,
    data_dir: PathBuf,
    project_id: String,
    rev: u64,
    doc: Arc<Document>,
    scene: Scene,
    time: f64,
    count: usize,
    at: Vec<Vec3>,
}

impl Job {
    fn size(&self) -> [f64; 2] {
        [self.scene.width, self.scene.height]
    }

    /// The scene's own cameras: the one on at the time first, then where each other one starts.
    fn outlooks(&self) -> Vec<CameraState> {
        let cameras = self.scene.layers.iter();
        let cameras = cameras.filter(|l| l.layer_type == LayerType::Camera && l.visible);
        let starts = cameras.filter_map(|l| {
            kino_anim::playback::shown_range(l, self.scene.duration).map(|(from, _)| from)
        });
        let mut found: Vec<CameraState> = Vec::new();
        for time in std::iter::once(self.time).chain(starts) {
            let state = kino_anim::scene_camera(&self.scene, time, None)
                .ok()
                .flatten();
            let new = state.filter(|s| {
                !found
                    .iter()
                    .any(|f| (f.x, f.y, f.z, f.pan_deg) == (s.x, s.y, s.z, s.pan_deg))
            });
            found.extend(new);
            if found.len() == OUTLOOKS {
                break;
            }
        }
        if found.is_empty() {
            found.push(CameraState::default());
        }
        found
    }

    fn places(&self) -> Vec<&Layer> {
        let shown = |l: &&Layer| {
            let range = kino_anim::shown_in(&self.scene, l);
            l.visible
                && is_drawn_place(l)
                && range.is_some_and(|(a, b)| a <= self.time && self.time <= b)
        };
        self.scene.layers.iter().filter(shown).collect()
    }

    /// How far it is along each ray to the nearest solid thing of the drawn places.
    fn ahead(
        &self,
        compositor: &mut GpuCompositor,
        places: &[&Layer],
        rays: &[[Vec3; 2]],
    ) -> Result<Vec<Option<f64>>, AgentError> {
        let mut nearest = vec![None; rays.len()];
        for place in places {
            let ids = [self.scene.id.as_str(), place.id.as_str()];
            let met = compositor
                .solids_ahead(&self.doc, ids, self.time, rays, Some(&self.media))
                .map_err(|e| AgentError::Internal(e.to_string()))?;
            for (near, met) in nearest.iter_mut().zip(met) {
                *near = match (*near, met) {
                    (Some(a), Some(b)) => Some(f64::min(a, b)),
                    (a, b) => a.or(b),
                };
            }
        }
        Ok(nearest)
    }

    /// The middles of the layers that stand in the scene.
    fn cards(&self) -> Vec<Vec3> {
        let opts = RenderTreeOptions::render_default();
        let tree = build_render_tree(&self.doc, &self.scene.id, self.time, &opts);
        let nodes = tree.map(|t| t.nodes).unwrap_or_default();
        let places = self.places();
        nodes
            .iter()
            .filter(|n| !places.iter().any(|p| p.id == n.id))
            .map(|n| n.card().middle())
            .filter(|at| at.iter().all(|v| v.is_finite()))
            .collect()
    }

    fn things(&self, compositor: &mut GpuCompositor) -> Result<Things, AgentError> {
        let [w, h] = self.size();
        let places = self.places();
        let outlooks = self.outlooks();
        let eye = eye_of(&outlooks[0], w, h);
        let mut at = Vec::new();
        let mut far = Vec::new();
        for cam in &outlooks {
            let eye = eye_of(cam, w, h);
            let [right, down, ahead] = axes(cam.pan_deg, cam.tilt_deg);
            let half = (cam.fov_deg * 0.5).to_radians().tan();
            let rays = RAYS.map(|[x, y]| {
                let way = plus(plus(ahead, right, x * half * w / h), down, y * half);
                [eye, way]
            });
            for ([_, way], met) in rays.iter().zip(self.ahead(compositor, &places, &rays)?) {
                if let Some(met) = met {
                    at.push(plus(eye, *way, met / long(*way)));
                    far.push(met);
                }
            }
        }
        let cards = if places.is_empty() || !self.at.is_empty() {
            self.cards()
        } else {
            Vec::new()
        };
        if at.is_empty() {
            far.extend(cards.iter().map(|c| long(plus(*c, eye, -1.0))));
            at = cards;
        }
        if !self.at.is_empty() {
            far = (self.at.iter())
                .map(|p| long(plus(*p, eye, -1.0)))
                .collect();
            at.clone_from(&self.at);
        }
        if at.is_empty() {
            return Err(bad(format!(
                "Nothing stands in {} at {} s for a camera to look at: give t, or cameras:{{at:[[x, y, z]]}}.",
                self.scene.name, self.time
            )));
        }
        far.sort_by(f64::total_cmp);
        Ok(Things {
            at,
            far: far[far.len() / 2].max(1.0),
            side: places.is_empty().then_some(outlooks[0].pan_deg),
        })
    }

    /// Spots around the things, `many` tried, with nothing solid between a spot and its thing.
    fn stands(
        &self,
        compositor: &mut GpuCompositor,
        things: &Things,
        dice: &mut Dice,
        many: usize,
    ) -> Result<Vec<View>, AgentError> {
        struct Stand {
            at: Vec3,
            out: Vec3,
            away: f64,
            lens: f64,
            aside: [f64; 2],
        }
        let places = self.places();
        let mut all: Vec<Stand> = Vec::with_capacity(many);
        for _ in 0..many {
            let turn = match things.side {
                Some(pan) => pan + 180.0 + dice.between([-SIDEWAYS, SIDEWAYS]),
                None => dice.between([0.0, 360.0]),
            };
            // More of them low than from overhead.
            let share = dice.roll().powf(1.6);
            let up = HEIGHTS[0] + (HEIGHTS[1] - HEIGHTS[0]) * share;
            let ((st, ct), (su, cu)) = (turn.to_radians().sin_cos(), up.to_radians().sin_cos());
            let which = (dice.roll() * things.at.len() as f64) as usize;
            all.push(Stand {
                at: things.at[which.min(things.at.len() - 1)],
                out: [st * cu, -su, ct * cu],
                away: things.far * dice.doubling(NEAR_FAR),
                lens: dice.doubling(LENSES),
                aside: [dice.between([-0.6, 0.6]), dice.between([-0.35, 0.35])],
            });
        }
        // Looked at from the thing itself, the first solid is what would be in the way.
        let rays: Vec<_> = (all.iter())
            .map(|s| [plus(s.at, s.out, s.away * SKIN), s.out])
            .collect();
        let first = self.ahead(compositor, &places, &rays)?;
        for (stand, first) in all.iter_mut().zip(first) {
            stand.away = first.map_or(stand.away, |first| stand.away.min(first * 0.85));
        }
        all.retain(|s| s.away >= things.far * NEAR_FAR[0]);
        // And back from the spot: one inside something solid meets it at once.
        let rays: Vec<_> = (all.iter())
            .map(|s| [plus(s.at, s.out, s.away), s.out.map(|v| -v)])
            .collect();
        let back = self.ahead(compositor, &places, &rays)?;
        let clear = |s: &Stand, met: Option<f64>| met.is_none_or(|met| met > s.away * CLEAR);
        let [w, h] = self.size();
        Ok(all
            .iter()
            .zip(back)
            .filter(|(s, met)| clear(s, *met))
            .map(|(s, _)| {
                // The thing is not always in the middle of the frame.
                let half = (s.lens * 0.5).to_radians().tan() * s.away;
                let [pan, tilt] = looking_along(s.out.map(|v| -v), 0.0);
                let [right, down, _] = axes(pan, tilt);
                let look = plus(s.at, right, s.aside[0] * half * w / h);
                View {
                    eye: plus(s.at, s.out, s.away).map(|v| round(v, 0)),
                    look: plus(look, down, s.aside[1] * half).map(|v| round(v, 0)),
                    lens: s.lens.round(),
                    roll: 0.0,
                }
            })
            .collect())
    }

    /// The project filmed from `view` at the sheet's time.
    fn filmed(&self, view: &View) -> (Document, Scene) {
        let [w, h] = self.size();
        let pose = view.pose([w, h], 0.0);
        let mut camera = create_layer_with_id(LayerType::Camera, "kino-scout");
        let number = |key: &str| pose[key].as_f64().unwrap_or(0.0);
        (camera.x, camera.y, camera.z) = (number("x"), number("y"), number("z"));
        let mut lens = camera.camera.unwrap_or_default();
        (lens.fov_deg, lens.pan_deg, lens.tilt_deg) =
            (view.lens, number("panDeg"), number("tiltDeg"));
        camera.camera = Some(lens);
        let mut doc = (*self.doc).clone();
        let mut scene = self.scene.clone();
        if let Some(one) = doc.scenes.iter_mut().find(|s| s.id == scene.id) {
            one.layers.insert(0, camera);
            scene = one.clone();
        }
        (doc, scene)
    }

    fn drawn(
        &self,
        compositor: &mut GpuCompositor,
        doc: &Document,
        scene: &Scene,
        titles: &[String],
    ) -> Result<Drawn, AgentError> {
        let options = RenderFrameOptions {
            fps: doc.fps.map_or(30.0, |r| r.as_f64()),
            hide: titles.to_vec(),
            ..Default::default()
        };
        let media = Some(&self.media as _);
        let mut renderer =
            CompositorFrameRenderer::new(compositor, doc, scene.id.clone(), options, media);
        let [w, h] = self.size();
        let frame = render_single_frame(&mut renderer, self.time, w, h, TILE)
            .map_err(|e| AgentError::Internal(e.to_string()))?;
        Ok(Drawn {
            features: features(&frame, GRID),
            frames: vec![frame],
            problem: None,
        })
    }

    fn run(self) -> Result<ToolResponse, AgentError> {
        let started = Instant::now();
        let mut compositor = self.media.compositor(&self.doc)?;
        let key = spot_key(&self.project_id);
        let before = read_sheets(&sheets_file(&self.data_dir, &key));
        let sheet_now = before.last().map_or(1, |s| s.sheet + 1);
        let mut dice = Dice::of(&format!("{} cameras {sheet_now}", self.project_id));
        let things = self.things(&mut compositor)?;
        // Titles and captions stay on the frame wherever the camera is: they say nothing about it.
        let titles: Vec<String> = (self.scene.layers.iter())
            .filter(|l| l.flat)
            .map(|l| l.id.clone())
            .collect();

        let now = self.drawn(&mut compositor, &self.doc, &self.scene, &titles)?;
        let wanted = self.count * TRIED_EACH;
        let stands = self.stands(&mut compositor, &things, &mut dice, wanted * 2)?;
        let mut tried: Vec<(View, Drawn)> = Vec::new();
        for view in stands {
            if tried.len() == wanted || started.elapsed() > DRAW_LIMIT {
                break;
            }
            let (doc, scene) = self.filmed(&view);
            let one = self.drawn(&mut compositor, &doc, &scene, &titles)?;
            if !flat(&one) {
                tried.push((view, one));
            }
        }
        let drawn = tried.len();
        let mut detail: Vec<f32> = tried.iter().map(|(_, one)| in_it(&one.features)).collect();
        let kept_from = {
            detail.sort_by(f32::total_cmp);
            detail.get(detail.len() / 2).copied().unwrap_or(0.0) * BARE
        };
        tried.retain(|(_, one)| in_it(&one.features) >= kept_from);
        if tried.is_empty() {
            return Err(bad(format!(
                "None of {} spots shows anything of {} at {} s. Give t, or what to look at: cameras:{{at:[[x, y, z]]}}.",
                wanted * 2,
                self.scene.name,
                self.time
            )));
        }
        let all: Vec<&[f32]> = tried.iter().map(|(_, one)| &one.features[..]).collect();
        let mut order = most_different_first(&now.features, &all);
        order.truncate(self.count);

        let aspect = self.scene.width / self.scene.height;
        let (columns, w, h) = sheet_plan(order.len() + 1, 1, aspect, TILE);
        let mut tiles = Vec::new();
        for (n, one) in std::iter::once(&now)
            .chain(order.iter().map(|i| &tried[*i].1))
            .enumerate()
        {
            let code = if n == 0 {
                "NOW".to_string()
            } else {
                format!("S{n}")
            };
            tiles.push(tile(one.frames[0].clone(), code, (w, h))?);
        }
        let page = compose_sheet(&tiles, columns, w, h)?;
        let path = cache_picture(&self.data_dir, &self.project_id, "cameras", self.rev, &page)?;

        let mut words = Vec::new();
        let mut listed = Vec::new();
        let mut kept = Vec::new();
        for (n, i) in order.iter().enumerate() {
            let view = &tried[*i].0;
            let code = format!("S{}", n + 1);
            let label = said(view, things.far);
            let point = |p: Vec3| p.map(|v| format!("{v}")).join(", ");
            words.push(format!(
                "{code} {label}, eye [{}], look [{}]",
                point(view.eye),
                point(view.look)
            ));
            listed.push(json!({ "spot": code, "label": label, "eye": view.eye, "look": view.look, "lens": view.lens }));
            kept.push(KeptTry {
                variant: code,
                label,
                op: json!(view),
                ops: Vec::new(),
            });
        }
        let nearest = order.iter().enumerate().flat_map(|(n, a)| {
            order[..n]
                .iter()
                .map(|b| apart(all[*a], all[*b]))
                .collect::<Vec<_>>()
        });
        let nearest = nearest.fold(f32::MAX, f32::min);
        let sheet = keep_sheet(
            &self.data_dir,
            &key,
            Sheet {
                sheet: 0,
                rev: self.rev,
                scene: self.scene.id.clone(),
                layer: String::new(),
                variants: kept,
            },
            SHEETS,
        )?;
        let text = format!(
            "camera sheet {sheet}: {} at {} s, the most different of {drawn} drawn (nothing saved): {}. edit {{op:\"shoot\", shots:[{{at:0, spot:\"S1\", to:{{push:0.2}}}}, {{at:\"cue:drop\", spot:\"S4\"}}]}} films from them; the same look again draws others.",
            crate::viewer::plural(order.len(), "spot"),
            self.time,
            words.join("; ")
        );
        let data = json!({
            "mode": "variants", "rev": self.rev, "sheet": sheet, "time": self.time,
            "spots": listed, "drawn": drawn,
            "closestPair": round(f64::from(if order.len() > 1 { nearest } else { 0.0 }), 4),
            "seconds": round(started.elapsed().as_secs_f64(), 1),
            "path": path, "width": page.width, "height": page.height,
        });
        Ok(ToolResponse::ok(data, text))
    }
}

/// How much of the picture has something in it: the share of its cells with detail.
fn in_it(features: &[f32]) -> f32 {
    let cells = features.as_chunks::<4>().0;
    let busy = cells.iter().filter(|f| f[3] > 0.01).count();
    busy as f32 / cells.len().max(1) as f32
}

/// A spot in words: how near, how high and how wide.
fn said(view: &View, far: f64) -> String {
    let way = plus(view.look, view.eye, -1.0);
    let away = long(way) / far;
    let near = if away < 0.3 {
        "close"
    } else if away < 0.9 {
        "near"
    } else {
        "far"
    };
    let down = way[1].atan2(way[0].hypot(way[2])).to_degrees();
    let height = if down > 55.0 {
        "overhead"
    } else if down > 22.0 {
        "high"
    } else if down > 6.0 {
        "above"
    } else {
        "low"
    };
    format!("{near}, {height}, {} degree lens", view.lens)
}

/// `cameras` of the look: true, a count, or `{at, count}`.
fn asked(given: &Value) -> Result<(usize, Vec<Vec3>), AgentError> {
    let count = match given {
        Value::Bool(true) => None,
        Value::Number(_) => Some(given),
        Value::Object(map) => {
            if let Some(key) = map.keys().find(|k| !["at", "count"].contains(&k.as_str())) {
                return Err(bad(format!(
                    "cameras has no field \"{key}\": {{at?:[[x, y, z], ...], count?:11}}."
                )));
            }
            map.get("count")
        }
        _ => {
            return Err(bad(
                "cameras is true, how many spots to show, or {at?:[[x, y, z], ...], count?:11}.",
            ));
        }
    };
    let count = match count {
        None => SHOWN,
        Some(n) => n
            .as_u64()
            .map(|n| n as usize)
            .filter(|n| (2..=SHOWN_MOST).contains(n))
            .ok_or_else(|| bad(format!("cameras shows 2 to {SHOWN_MOST} spots.")))?,
    };
    let at = match given.get("at").filter(|v| !v.is_null()) {
        None => Vec::new(),
        Some(points) => {
            let one = points.get(0).is_some_and(Value::is_number);
            let points = if one {
                vec![points.clone()]
            } else {
                points.as_array().cloned().unwrap_or_default()
            };
            let points = points.iter().map(|p| crate::camera_op::point(p, "at"));
            points.collect::<Result<_, _>>().map_err(bad)?
        }
    };
    Ok((count, at))
}

pub(crate) async fn look_cameras(
    svc: &AgentService,
    project_id: &str,
    rev: u64,
    doc: Arc<Document>,
    scene: &Scene,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let (count, at) = asked(&input["cameras"])?;
    let time = match input.get("t").and_then(Value::as_f64) {
        Some(t) if t < 0.0 || t > scene.duration => {
            return Err(bad(format!(
                "t is outside {} (0 to {} s).",
                scene.name, scene.duration
            )));
        }
        Some(t) => t,
        None => {
            // When most of the scene's drawn places are there: the middle of the first one.
            let mut places = scene
                .layers
                .iter()
                .filter(|l| l.visible && is_drawn_place(l));
            let range = places
                .find_map(|l| kino_anim::shown_in(scene, l))
                .unwrap_or((0.0, scene.duration));
            round((range.0 + range.1) * 0.5, 2)
        }
    };
    let job = Job {
        media: StageMedia::new(svc.media()),
        data_dir: svc.config().data_dir.clone(),
        project_id: project_id.to_string(),
        rev,
        doc,
        scene: scene.clone(),
        time,
        count,
        at,
    };
    tokio::task::spawn_blocking(move || job.run())
        .await
        .map_err(|e| AgentError::Internal(format!("look worker failed: {e}")))?
}
