//! The `look` modes that draw moments of a video: `sheet`, `frame`, `frames`, `zoom`, `strip`,
//! `compare`, `changed`, `variants` and `source`. Timing and page layout are in `look_plan`.
//!
//! Each of them also says what it drew ([`Seen`]), so `changed` knows what to compare with.

use std::collections::HashSet;
use std::path::Path;

use kino_anim::{animation_playback_length, evaluate_scene, media_frame_state};
use kino_geom::BoundingBox;
use kino_ops::world_matrix_of;
use kino_quality::check_view::ink_box;
use kino_render_gpu::ffmpeg_pipe::RgbaFrameBuffer;
use kino_render_gpu::fit;
use kino_render_gpu::look::{
    CropRect, FRAMES_MOST, LookCanvas, LookTile, PAGE_WIDTH, SHEET_FRAMES, STRIP_TILES,
    TILE_LONG_EDGE, TIMES_MOST, ZOOM_EDGE, changed_pixels, compose_sheet, even_times,
    render_single_frame, sheet_times, tile_size,
};
use kino_render_gpu::{CompositorFrameRenderer, RenderFrameOptions};
use kino_schema::{Document, Layer, LayerType, Scene};
use kino_store::{AgentCodes, AgentState, MediaRecord, media_allowed_in};
use kino_text::FontRegistry;
use serde_json::{Value, json};

use crate::look::cache_picture;
use crate::look_plan::{
    Crop, Span, clip_to_unit, columns_for, every_nth, grid_cells, probe_times, sec, span_picks,
    spans_of_flags, times_edge, times_plan, times_tile,
};
use crate::refs::{RefKind, RefResolver, document_objects, ref_name};
use crate::stage_media::StageMedia;
use crate::types::{AgentError, ToolResponse};

pub(crate) const FRAME_MODES: [&str; 9] = [
    "sheet", "frame", "frames", "zoom", "strip", "compare", "changed", "variants", "source",
];

/// Two pictures differ when at least this many pixels do (fewer is the renderer's own noise).
const CHANGED_PIXELS: usize = 8;
/// The longest edge `frame` draws.
const FRAME_EDGE: u32 = 1280;
/// Clips on one page of `source`, and the height of their pictures.
const CLIPS_A_PAGE: usize = 7;
const CLIP_HEIGHT: u32 = 120;
const CLIP_FRAMES: usize = 6;
const WHITE: [u8; 4] = [0xff, 0xff, 0xff, 0xff];
const YELLOW: [u8; 4] = [0xff, 0xd2, 0x3f, 0xff];

/// What one look works on. Everything that needs the store is read before drawing starts.
pub(crate) struct LookAt<'a> {
    pub media: &'a StageMedia,
    pub data_dir: &'a Path,
    pub project_id: &'a str,
    pub doc: &'a Document,
    pub rev: u64,
    pub scene: &'a Scene,
    pub codes: &'a AgentCodes,
    pub state: &'a AgentState,
    pub input: &'a Value,
    /// The earlier version `compare` and `changed` look back at, when it is still kept.
    pub older: Option<&'a Document>,
    /// Media records, read for `source` only.
    pub records: &'a [MediaRecord],
    /// The hero candidates block of `source` (kept moments only), read before drawing.
    pub heroes: &'a [String],
}

/// What a look drew, kept so `changed` can tell what is different since.
pub(crate) struct Seen {
    /// A scene's id, or "all" for a sheet of every scene.
    pub key: String,
    pub value: Value,
}

pub(crate) struct Looked {
    pub answer: ToolResponse,
    pub seen: Option<Seen>,
}

/// One picture to draw: a moment of a scene, whole or cropped (in scene units).
struct Shot<'a> {
    scene: &'a Scene,
    time: f64,
    label: String,
    crop: Option<Crop>,
}

impl<'a> Shot<'a> {
    fn new(scene: &'a Scene, time: f64) -> Self {
        Self {
            scene,
            time,
            label: format!("{time}s"),
            crop: None,
        }
    }

    fn labeled(scene: &'a Scene, time: f64, label: String) -> Self {
        Self {
            label,
            ..Self::new(scene, time)
        }
    }
}

/// The look `changed` compares with: its key and what was saved for it.
pub(crate) fn earlier_look<'a>(
    state: &'a AgentState,
    doc: &Document,
    scene: &Scene,
    scene_asked: bool,
) -> Option<(String, &'a Value)> {
    let drew = |key: &str| {
        state
            .looks
            .get(key)
            .filter(|look| look["frames"].as_array().is_some_and(|f| !f.is_empty()))
    };
    let last_was_all = state.extra.get("lastLook").and_then(Value::as_str) == Some("all");
    if !scene_asked
        && doc.scenes.len() > 1
        && last_was_all
        && let Some(look) = drew("all")
    {
        return Some(("all".to_string(), look));
    }
    drew(&scene.id)
        .or_else(|| {
            drew("all").filter(|look| frames_of(look).iter().any(|(id, _)| id == &scene.id))
        })
        .map(|look| (scene.id.clone(), look))
}

/// The scene and time of each frame a saved look drew.
fn frames_of(look: &Value) -> Vec<(String, f64)> {
    look["frames"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|frame| {
            Some((
                frame["scene"].as_str()?.to_string(),
                frame["time"].as_f64()?,
            ))
        })
        .collect()
}

fn bad(text: impl Into<String>) -> AgentError {
    AgentError::InvalidInput(text.into())
}

impl<'a> LookAt<'a> {
    pub fn run(&self, mode: &str) -> Result<Looked, AgentError> {
        let chosen = !self.input["times"].is_null() || !self.input["every"].is_null();
        match mode {
            "frame" | "frames" if chosen || (mode == "frame" && self.text("layer").is_some()) => {
                self.times(mode)
            }
            "sheet" => self.sheet(),
            "frame" => self.frame(),
            "frames" => self.frames(),
            "zoom" => self.zoom(),
            "strip" => self.strip(),
            "compare" => self.compare(),
            "changed" => self.changed(),
            "variants" => self.variants(),
            "source" => self.source(),
            _ => Err(bad(format!("look has no mode \"{mode}\"."))),
        }
    }

    // ---- what was asked ---------------------------------------------------------------------

    fn text(&self, key: &str) -> Option<&'a str> {
        self.input[key]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// Seconds in `key`: a number, 0 or more, at most the scene's length.
    fn seconds(&self, key: &str, scene: &Scene) -> Result<Option<f64>, AgentError> {
        match &self.input[key] {
            Value::Null => Ok(None),
            value => match value.as_f64().filter(|t| t.is_finite() && *t >= 0.0) {
                Some(time) => Ok(Some(time.min(scene.duration))),
                None => Err(bad(format!(
                    "{key} is seconds from the start of the scene (0 or more)."
                ))),
            },
        }
    }

    /// The moment asked for: `t`, or `time` or `at` in its place.
    fn moment(&self, scene: &Scene) -> Result<Option<f64>, AgentError> {
        for key in ["t", "time", "at"] {
            if let Some(time) = self.seconds(key, scene)? {
                return Ok(Some(time));
            }
        }
        Ok(None)
    }

    fn stretch(&self, scene: &Scene) -> Result<(f64, f64), AgentError> {
        let from = self.seconds("from", scene)?.unwrap_or(0.0);
        let to = self.seconds("to", scene)?.unwrap_or(scene.duration);
        if to <= from {
            return Err(bad(format!(
                "from must be before to, inside the scene (0-{}s).",
                scene.duration
            )));
        }
        Ok((from, to))
    }

    fn width(&self) -> Option<u32> {
        self.input["width"]
            .as_f64()
            .map(|w| w.round().clamp(2.0, 4096.0) as u32)
    }

    /// `times` as a list, or as the text `1, 1.5, 2` the command sends.
    fn asked_times(&self) -> Result<Option<Vec<f64>>, AgentError> {
        let times: Option<Vec<f64>> = match &self.input["times"] {
            Value::Null => return Ok(None),
            Value::Array(list) => list.iter().map(Value::as_f64).collect(),
            Value::String(text) => text
                .split([',', ' '])
                .filter(|part| !part.is_empty())
                .map(|part| part.parse().ok())
                .collect(),
            Value::Number(one) => one.as_f64().map(|t| vec![t]),
            _ => None,
        };
        times
            .filter(|list| !list.is_empty() && list.iter().all(|t| t.is_finite() && *t >= 0.0))
            .map(Some)
            .ok_or_else(|| {
                bad("times is a list of seconds from the start (0 or more), such as [1.2, 1.5, 1.9].")
            })
    }

    fn rate(&self) -> f64 {
        self.doc.fps.map_or(30.0, |fps| fps.as_f64())
    }

    fn name(&self, id: &str) -> String {
        ref_name(id, self.codes)
    }

    fn resolve(&self, raw: &str, kind: RefKind) -> Result<String, AgentError> {
        RefResolver::new(self.doc, self.codes)
            .resolve(raw, kind)
            .map_err(|e| AgentError::NotFound(e.message))
    }

    /// The layer `raw` names and the scene it is in.
    fn layer(&self, raw: &str) -> Result<(&'a Scene, &'a Layer), AgentError> {
        let id = self.resolve(raw, RefKind::Layer)?;
        self.doc
            .scenes
            .iter()
            .find_map(|scene| Some((scene, scene.layers.iter().find(|layer| layer.id == id)?)))
            .ok_or_else(|| AgentError::NotFound(format!("Layer \"{raw}\" not found.")))
    }

    /// The bundled fonts and the uploaded ones this video uses, to measure text with.
    fn fonts(&self) -> FontRegistry {
        let mut fonts = FontRegistry::with_bundled();
        self.media.register_fonts(&mut fonts, self.doc);
        fonts
    }

    // ---- drawing ----------------------------------------------------------------------------

    /// Draws each shot with the scene's long edge `edge(scene)` px. One renderer draws them all.
    fn draw(
        &self,
        doc: &Document,
        shots: &[Shot],
        edge: impl Fn(&Scene) -> u32,
    ) -> Result<Vec<RgbaFrameBuffer>, AgentError> {
        let options = RenderFrameOptions {
            fps: doc.fps.map_or(30.0, |fps| fps.as_f64()),
            ..RenderFrameOptions::default()
        };
        let mut compositor = self.media.compositor(doc)?;
        let mut frames = Vec::with_capacity(shots.len());
        for shot in shots {
            let scene = shot.scene;
            let mut renderer = CompositorFrameRenderer::new(
                &mut compositor,
                doc,
                scene.id.clone(),
                options.clone(),
                Some(self.media),
            );
            frames.push(render_single_frame(
                &mut renderer,
                shot.time,
                scene.width,
                scene.height,
                edge(scene),
            )?);
        }
        Ok(frames)
    }

    /// Draws the shots as one page of labeled tiles.
    fn page(
        &self,
        shots: &[Shot],
        long_edge: u32,
        columns: Option<usize>,
    ) -> Result<RgbaFrameBuffer, AgentError> {
        let first = shots.first().ok_or_else(|| bad("Nothing to draw."))?.scene;
        let (w, h, _) = tile_size(first.width, first.height, long_edge);
        let frames = self.draw(self.doc, shots, |_| long_edge)?;
        let tiles = shots
            .iter()
            .zip(frames)
            .map(|(shot, frame)| tile(frame, shot.label.clone(), (w, h)))
            .collect::<Result<Vec<_>, _>>()?;
        let columns = columns.unwrap_or_else(|| columns_for(tiles.len(), w, h));
        Ok(compose_sheet(&tiles, columns, w, h)?)
    }

    /// Saves the pages and builds the answer. Without pages, the text says why there is none.
    fn answer(
        &self,
        mode: &str,
        pages: &[RgbaFrameBuffer],
        text: String,
        extra: Value,
    ) -> Result<ToolResponse, AgentError> {
        let mut data = json!({ "mode": mode, "rev": self.rev });
        let mut paths = Vec::with_capacity(pages.len());
        for (index, page) in pages.iter().enumerate() {
            let name = format!("{mode}-p{}", index + 1);
            paths.push(cache_picture(
                self.data_dir,
                self.project_id,
                &name,
                self.rev,
                page,
            )?);
        }
        if let Some(first) = pages.first() {
            data["path"] = json!(paths[0]);
            data["width"] = json!(first.width);
            data["height"] = json!(first.height);
        }
        if paths.len() > 1 {
            data["pages"] = json!(paths);
        }
        for (key, value) in extra.as_object().into_iter().flatten() {
            data[key] = value.clone();
        }
        Ok(ToolResponse::ok(data, text))
    }

    fn seen(&self, key: &str, mode: &str, shots: &[Shot]) -> Option<Seen> {
        let frames: Vec<Value> = shots
            .iter()
            .map(|shot| json!({ "scene": shot.scene.id, "time": shot.time }))
            .collect();
        Some(Seen {
            key: key.to_string(),
            value: json!({ "mode": mode, "rev": self.rev, "frames": frames }),
        })
    }

    // ---- modes ------------------------------------------------------------------------------

    fn sheet(&self) -> Result<Looked, AgentError> {
        let stretch = !self.input["from"].is_null() || !self.input["to"].is_null();
        let one_scene = self.text("scene").is_some() || self.text("sceneId").is_some();
        if !one_scene && !stretch && self.doc.scenes.len() > 1 {
            let shots: Vec<Shot> = self
                .doc
                .scenes
                .iter()
                .take(SHEET_FRAMES)
                .map(|scene| {
                    let time = sec(scene.duration * 0.6);
                    let label = format!("{} {time}s", self.name(&scene.id));
                    Shot::labeled(scene, time, label)
                })
                .collect();
            let page = self.page(&shots, TILE_LONG_EDGE, None)?;
            let left = self.doc.scenes.len() - shots.len();
            let text = format!(
                "sheet: one frame (at 60%) from each of {} scenes{}; look {{mode:\"sheet\", scene}} for {SHEET_FRAMES} frames of one",
                shots.len(),
                if left > 0 {
                    format!(" ({left} more not drawn)")
                } else {
                    String::new()
                }
            );
            return Ok(Looked {
                answer: self.answer("sheet", &[page], text, json!({}))?,
                seen: self.seen("all", "sheet", &shots),
            });
        }
        let scene = self.scene;
        let (from, to) = self.stretch(scene)?;
        let times = if stretch {
            // Never exactly at the scene's end, where nothing is on screen any more.
            let last = sheet_times(scene.duration, 2)[1];
            even_times(from, to.min(last).max(from), SHEET_FRAMES)
        } else {
            sheet_times(scene.duration, SHEET_FRAMES)
        };
        let shots: Vec<Shot> = times.iter().map(|&t| Shot::new(scene, t)).collect();
        let page = self.page(&shots, TILE_LONG_EDGE, None)?;
        let text = format!(
            "sheet {} {}-{}s: {}",
            self.name(&scene.id),
            sec(from),
            sec(to),
            numbered(&times)
        );
        Ok(Looked {
            answer: self.answer("sheet", &[page], text, json!({ "times": times }))?,
            seen: self.seen(&scene.id, "sheet", &shots),
        })
    }

    fn frame(&self) -> Result<Looked, AgentError> {
        let scene = self.scene;
        let asked = self.moment(scene)?.unwrap_or(sec(scene.duration / 2.0));
        // With its own frame rate, the video shows the nearest of its frames.
        let time = match self.doc.fps {
            Some(_) => ((asked * self.rate()).round() / self.rate()).min(scene.duration),
            None => asked,
        };
        let most = (f64::from(FRAME_EDGE) * (scene.width / scene.height).min(1.0)) as u32;
        let wanted = self
            .width()
            .unwrap_or(scene.width.min(480.0) as u32)
            .max(64);
        let width = wanted.min(most);
        let edge = (f64::from(width) * scene.width.max(scene.height) / scene.width).round() as u32;
        let shots = [Shot::new(scene, time)];
        let frames = self.draw(self.doc, &shots, |_| edge)?;
        let text = format!(
            "frame {} @{}s {width}px{}",
            self.name(&scene.id),
            sec(time),
            if wanted > width {
                format!(" (at most {FRAME_EDGE} px on the long edge; zoom {{layer}} shows detail)")
            } else {
                String::new()
            }
        );
        Ok(Looked {
            answer: self.answer("frame", &frames, text, json!({ "at": time }))?,
            seen: self.seen(&scene.id, "frame", &shots),
        })
    }

    /// Every output frame of a stretch, 6 to a row.
    fn frames(&self) -> Result<Looked, AgentError> {
        let scene = self.scene;
        let rate = self.rate();
        let from = match self.seconds("from", scene)? {
            Some(from) => Some(from),
            None => self.moment(scene)?,
        }
        .ok_or_else(|| {
            bad(format!(
                "frames needs from (seconds; to defaults to {}s later), or times:[1, 1.5, 2] (up to {TIMES_MOST} chosen times).",
                sec((FRAMES_MOST - 1) as f64 / rate)
            ))
        })?;
        let to = self
            .seconds("to", scene)?
            .unwrap_or((from + (FRAMES_MOST - 1) as f64 / rate).min(scene.duration));
        if to < from {
            return Err(bad("from must be before to."));
        }
        if self.text("layer").is_some() {
            return self.times("frames");
        }
        let (times, rest) = every_nth(from, to, 1, FRAMES_MOST, rate);
        let shots = labeled_frames(scene, &times, rate);
        let edge = self.width().unwrap_or(TILE_LONG_EDGE).clamp(96, 480);
        let page = self.page(&shots, edge, Some(6))?;
        let mut text = format!(
            "frames {} {}-{}s: {} frames at {} fps, 6 a row",
            self.name(&scene.id),
            sec(times[0]),
            sec(*times.last().expect("at least one")),
            times.len(),
            sec(rate)
        );
        let mut answer_next = None;
        if let Some(rest) = rest {
            let call = format!("look {{mode:\"frames\", from:{rest}, to:{}}}", sec(to));
            text.push_str(&format!(
                "; at most {FRAMES_MOST} a call: {call} for the rest"
            ));
            answer_next = Some(call);
        }
        let mut answer =
            self.answer("frames", &[page], text, json!({ "times": rounded(&times) }))?;
        answer.next = answer_next;
        Ok(Looked {
            answer,
            seen: self.seen(&scene.id, "frames", &shots),
        })
    }

    /// Chosen times (`times`, or every n-th frame), on as few pages as fit, cropped to a layer
    /// when one is named.
    fn times(&self, mode: &str) -> Result<Looked, AgentError> {
        let (scene, layer) = match self.text("layer") {
            Some(raw) => {
                let (scene, layer) = self.layer(raw)?;
                (scene, Some(layer))
            }
            None => (self.scene, None),
        };
        let rate = self.rate();
        let mut left = Vec::new();
        let mut times = match self.asked_times()? {
            Some(times) => times.iter().map(|t| t.min(scene.duration)).collect(),
            None if mode == "frame" && self.input["every"].is_null() => {
                vec![self.moment(scene)?.unwrap_or(sec(scene.duration / 2.0))]
            }
            None => {
                let every = match &self.input["every"] {
                    Value::Null | Value::Bool(true) => 1,
                    value => value.as_f64().filter(|n| *n >= 1.0).ok_or_else(|| {
                        bad("every is a whole number of frames, 1 or more: every:4 draws every 4th frame from from to to.")
                    })? as usize,
                };
                let from = match self.seconds("from", scene)? {
                    Some(from) => from,
                    None => self.moment(scene)?.unwrap_or(0.0),
                };
                let to = self.seconds("to", scene)?.unwrap_or(scene.duration);
                every_nth(from, to.max(from), every, usize::MAX, rate).0
            }
        };
        if times.len() > TIMES_MOST {
            left = times.split_off(TIMES_MOST);
        }
        let crop = match layer {
            Some(layer) => Some(self.crop_of(scene, layer, &times)?),
            None => None,
        };

        let size = (scene.width, scene.height);
        let (tile_px, scale) = if mode == "frame" && times.len() <= 4 {
            let gaps = 4 * (times.len() as u32 - 1);
            let fit = (PAGE_WIDTH - gaps) / times.len() as u32;
            let wanted = self.width().unwrap_or(scene.width.min(480.0) as u32);
            times_tile(size, crop, Err(wanted.max(64).min(fit).min(FRAME_EDGE)))
        } else {
            let edge = match self.width() {
                Some(width) => width.clamp(96, 480),
                None => times_edge(times.len(), size, crop),
            };
            times_tile(size, crop, Ok(edge))
        };
        let plan = times_plan(times.len(), tile_px);
        let mut not_drawn = times.split_off(plan.shown);
        not_drawn.extend(left);

        let mut shots = labeled_frames(scene, &times, rate);
        for shot in &mut shots {
            shot.crop = crop;
        }
        let edge = (size.0.max(size.1) * scale).round().max(2.0) as u32;
        let frames = self.draw(self.doc, &shots, |_| edge)?;
        let tiles: Vec<LookTile> = shots
            .iter()
            .zip(frames)
            .map(|(shot, frame)| LookTile {
                crop: shot.crop.map(|crop| crop.in_frame(&frame, scene.width)),
                label: shot.label.clone(),
                frame,
            })
            .collect();
        let pages = tiles
            .chunks(plan.per_page)
            .map(|page| compose_sheet(page, plan.columns, tile_px.0, tile_px.1))
            .collect::<Result<Vec<_>, _>>()?;

        let mut text = format!("{mode} {}", self.name(&scene.id));
        if let (Some(layer), Some(crop)) = (layer, crop) {
            text.push_str(&format!(
                " cropped to {} ({crop}, its part on screen at any of the times)",
                self.name(&layer.id)
            ));
        }
        text.push_str(&format!(
            ": {} on {}, tiles {}x{}, each labeled time and frame number at {} fps: {}",
            plural(times.len(), "time"),
            plural(pages.len(), "page"),
            tile_px.0,
            tile_px.1,
            sec(rate),
            listed(&times)
        ));
        let mut next = None;
        if !not_drawn.is_empty() {
            let layer = self
                .text("layer")
                .map_or(String::new(), |raw| format!(", layer:{}", json!(raw)));
            let count = not_drawn.len();
            let call = format!(
                "look {{mode:\"frames\", times:[{}]{layer}}}",
                listed(&not_drawn[..count.min(TIMES_MOST)]).replace(' ', ", ")
            );
            text.push_str(&format!(
                "\nnot drawn: {}; {call}",
                plural(count, "more time")
            ));
            next = Some(call);
        }
        let extra = json!({ "times": rounded(&times) });
        let mut answer = self.answer(mode, &pages, text, extra)?;
        answer.next = next;
        Ok(Looked {
            answer,
            seen: self.seen(&scene.id, mode, &shots),
        })
    }

    fn zoom(&self) -> Result<Looked, AgentError> {
        let raw = self
            .text("layer")
            .ok_or_else(|| bad("zoom needs layer (a name or code)."))?;
        let (scene, layer) = self.layer(raw)?;
        let time = match self.moment(scene)? {
            Some(time) => time,
            None => settled_time(layer, scene, &self.fonts()),
        };
        let crop = self.crop_of(scene, layer, &[time])?;
        let long = crop.width.max(crop.height);
        let detail = (f64::from(ZOOM_EDGE) / long).max(scene.width.min(480.0) / scene.width);
        let scale = detail
            .min(2.0)
            .min(4096.0 / scene.width.max(scene.height))
            .min(f64::from(FRAME_EDGE) / long);
        let shots = [Shot::new(scene, time)];
        let edge = (scene.width.max(scene.height) * scale).round().max(2.0) as u32;
        let frame = self.draw(self.doc, &shots, |_| edge)?.remove(0);
        let part = crop.in_frame(&frame, scene.width);
        let mut canvas = LookCanvas::dark(part.width, part.height)?;
        canvas.draw_rgba(&frame, Some(part), 0, 0, part.width, part.height)?;

        let evaluated = evaluate_scene(scene, time).unwrap_or_else(|_| scene.clone());
        let at = evaluated
            .layers
            .iter()
            .find(|item| item.id == layer.id)
            .unwrap_or(layer);
        let mut text = format!(
            "zoom {} @{}s crop {crop} at {:.2}x (the layer is {}x{})",
            self.name(&layer.id),
            sec(time),
            scale,
            (at.width * at.scale_x).abs().round(),
            (at.height * at.scale_y).abs().round(),
        );
        let grid = self.input["grid"].as_bool() == Some(true) || self.text("grid") == Some("true");
        if grid && at.width > 0.0 && at.height > 0.0 {
            let (columns, rows) = grid_cells(at.width, at.height);
            let matrix = world_matrix_of(at, &evaluated.layers);
            let place = |x: f64, y: f64| {
                let p = matrix.transform_point(x, y);
                (
                    (p.x * scale) as f32 - part.x as f32,
                    (p.y * scale) as f32 - part.y as f32,
                )
            };
            draw_grid(&mut canvas, (at.width, at.height), (columns, rows), place);
            text.push_str(&format!(
                "\ngrid {columns} x {rows} over the layer's own box (0,0 is its top left; a path's points use these units): each cell is {}x{}. Letters run left to right, numbers top to bottom. Drawn on this picture only.",
                sec(at.width / columns as f64),
                sec(at.height / rows as f64)
            ));
        }
        let extra = json!({ "at": time, "layer": self.name(&layer.id), "crop": crop.json() });
        Ok(Looked {
            answer: self.answer("zoom", &[canvas.into_rgba()], text, extra)?,
            seen: self.seen(&scene.id, "zoom", &shots),
        })
    }

    /// One animation in 6 frames, or in every frame with `every:true`.
    fn strip(&self) -> Result<Looked, AgentError> {
        let raw = self.text("anim").ok_or_else(|| {
            bad("strip needs anim (an animation name, code, or layer.kind such as cta.in).")
        })?;
        let id = self.resolve(raw, RefKind::Animation)?;
        let objects = document_objects(self.doc);
        let (scene, layer, animation, _, offset) = objects
            .animations
            .iter()
            .find(|entry| entry.2.id() == id)
            .ok_or_else(|| AgentError::NotFound(format!("Animation \"{raw}\" not found.")))?;
        let start = (animation.start() + offset).clamp(0.0, scene.duration);
        let length = match layer {
            Some(layer) => animation_playback_length(layer, animation, Some(&self.fonts())),
            None => animation_playback_length(
                &kino_schema::create_layer(LayerType::Rectangle),
                animation,
                None,
            ),
        }
        .unwrap_or(0.0);
        let end = (start + length).min(scene.duration);
        let every = match &self.input["every"] {
            Value::Bool(every) => *every,
            Value::String(every) => every == "true",
            _ => false,
        };
        let (times, rest) = if every {
            every_nth(start, end, 1, FRAMES_MOST, self.rate())
        } else {
            (even_times(start, end, STRIP_TILES), None)
        };
        let shots = labeled_frames(scene, &times, self.rate());
        let page = self.page(&shots, TILE_LONG_EDGE, Some(STRIP_TILES))?;
        let mut text = format!(
            "strip {} {}-{}s: {}",
            self.name(&id),
            sec(start),
            sec(end),
            numbered(&times)
        );
        if let Some(rest) = rest {
            text.push_str(&format!(
                "; look {{mode:\"frames\", from:{rest}, to:{}}} for the rest",
                sec(end)
            ));
        }
        Ok(Looked {
            answer: self.answer("strip", &[page], text, json!({ "times": rounded(&times) }))?,
            seen: self.seen(&scene.id, "strip", &shots),
        })
    }

    fn compare(&self) -> Result<Looked, AgentError> {
        let rev = self.input["rev"]
            .as_u64()
            .ok_or_else(|| bad("compare needs rev, the earlier revision to compare with."))?;
        let older = self.older.ok_or_else(|| {
            AgentError::NotFound(format!(
                "rev {rev} is not kept (only the latest versions are). history lists what is."
            ))
        })?;
        let scene = self.scene;
        let was = scene_in(older, &scene.id).ok_or_else(|| {
            AgentError::NotFound(format!(
                "{} did not exist at rev {rev}.",
                self.name(&scene.id)
            ))
        })?;
        let times = sheet_times(scene.duration, SHEET_FRAMES);
        let shots = |scene| -> Vec<Shot> { times.iter().map(|&t| Shot::new(scene, t)).collect() };
        let before = self.draw(older, &shots(was), |_| TILE_LONG_EDGE)?;
        let after = self.draw(self.doc, &shots(scene), |_| TILE_LONG_EDGE)?;
        let (w, h, _) = tile_size(scene.width, scene.height, TILE_LONG_EDGE);
        let mut tiles = Vec::new();
        let mut differing = Vec::new();
        for ((old, new), &time) in before.into_iter().zip(after).zip(&times) {
            if changed_pixels(&old, &new) < CHANGED_PIXELS {
                continue;
            }
            differing.push(time);
            if differing.len() <= 6 {
                tiles.push(tile(old, format!("rev {rev} {time}s"), (w, h))?);
                tiles.push(tile(new, format!("rev {} {time}s", self.rev), (w, h))?);
            }
        }
        let name = self.name(&scene.id);
        let (pages, text) = if tiles.is_empty() {
            let text = format!(
                "compare: no visible difference in {name} between rev {rev} and rev {} at {} times",
                self.rev,
                times.len()
            );
            (Vec::new(), text)
        } else {
            let more = differing.len().saturating_sub(6);
            let text = format!(
                "compare {name} rev {rev} (left) vs rev {} (right) at {}s{}",
                self.rev,
                listed(&differing[..differing.len() - more]).replace(' ', "s, "),
                if more > 0 {
                    format!("; {} also differ: not drawn", plural(more, "later time"))
                } else {
                    String::new()
                }
            );
            (vec![compose_sheet(&tiles, 2, w, h)?], text)
        };
        let extra = json!({ "against": rev, "differing": differing });
        Ok(Looked {
            answer: self.answer("compare", &pages, text, extra)?,
            seen: None,
        })
    }

    /// Only what looks different since the last look, found by comparing the two versions.
    fn changed(&self) -> Result<Looked, AgentError> {
        let asked = self.text("scene").is_some() || self.text("sceneId").is_some();
        let (key, previous) =
            earlier_look(self.state, self.doc, self.scene, asked).ok_or_else(|| {
                bad(format!(
                    "No earlier look at {} to compare with. Use look {{mode:\"sheet\"}} first.",
                    self.name(&self.scene.id)
                ))
            })?;
        let all = key == "all";
        let rev = previous["rev"].as_u64().unwrap_or(0);
        let place = if all {
            "the scenes".to_string()
        } else {
            self.name(&self.scene.id)
        };
        let mut remembered = previous.clone();
        remembered["rev"] = json!(self.rev);
        let seen = Some(Seen {
            key: key.clone(),
            value: remembered,
        });
        if rev == self.rev {
            let text = format!(
                "nothing changed: {place} is still at rev {rev}, the version you last looked at"
            );
            return Ok(Looked {
                answer: self.answer("changed", &[], text, json!({ "against": rev }))?,
                seen,
            });
        }
        let older = self.older.ok_or_else(|| {
            AgentError::NotFound(format!(
                "You last looked at rev {rev}, which is not kept any more. Use look {{mode:\"sheet\"}}."
            ))
        })?;

        let drawn = frames_of(previous);
        let scenes: Vec<&Scene> = if all {
            self.doc.scenes.iter().collect()
        } else {
            vec![self.scene]
        };
        let mut spans: Vec<Span> = Vec::new();
        for (index, scene) in scenes.iter().enumerate() {
            let Some(was) = scene_in(older, &scene.id) else {
                spans.push(Span::new(index, 0.0, scene.duration));
                continue;
            };
            if was == *scene {
                continue;
            }
            let (mut times, step, last) = probe_times(scene.duration);
            let own = drawn.iter().filter(|(id, _)| id == &scene.id);
            times.extend(own.map(|(_, time)| time.min(last)));
            times.sort_by(f64::total_cmp);
            times.dedup();
            let shots =
                |scene| -> Vec<Shot> { times.iter().map(|&t| Shot::new(scene, t)).collect() };
            let before = self.draw(older, &shots(was), |_| TILE_LONG_EDGE)?;
            let after = self.draw(self.doc, &shots(scene), |_| TILE_LONG_EDGE)?;
            let flags: Vec<bool> = before
                .iter()
                .zip(&after)
                .map(|(old, new)| changed_pixels(old, new) >= CHANGED_PIXELS)
                .collect();
            spans.extend(spans_of_flags(index, &times, &flags, step, last));
        }
        let extra = |spans: &[Span]| {
            let spans: Vec<Value> = spans
                .iter()
                .map(|s| json!({ "scene": self.name(&scenes[s.scene].id), "from": s.from, "to": s.to }))
                .collect();
            json!({ "against": rev, "spans": spans })
        };
        if spans.is_empty() {
            let text =
                format!("nothing visible changed in {place} since your last look (rev {rev})");
            return Ok(Looked {
                answer: self.answer("changed", &[], text, extra(&spans))?,
                seen,
            });
        }
        let (picks, left) = span_picks(&spans, SHEET_FRAMES);
        let shots: Vec<Shot> = picks
            .iter()
            .map(|(span, time)| {
                let scene = scenes[span.scene];
                let name = if all {
                    format!("{} ", self.name(&scene.id))
                } else {
                    String::new()
                };
                Shot::labeled(
                    scene,
                    *time,
                    format!("{name}{time}s in {}-{}s", span.from, span.to),
                )
            })
            .collect();
        let page = self.page(&shots, 320, None)?;
        let labels: Vec<&str> = shots.iter().map(|shot| shot.label.as_str()).collect();
        let mut text = format!(
            "changed since your last look at {place} (rev {rev}): {}\n{}",
            labels.join(", "),
            plural(spans.len(), "changed span")
        );
        let mut next = None;
        if let Some(first) = left.first() {
            let same: Vec<f64> = left
                .iter()
                .filter(|span| span.scene == first.scene)
                .take(TIMES_MOST)
                .map(|span| sec((span.from + span.to) / 2.0))
                .collect();
            let call = format!(
                "look {{mode:\"frames\", scene:{}, times:[{}]}}",
                json!(self.name(&scenes[first.scene].id)),
                listed(&same).replace(' ', ", ")
            );
            text.push_str(&format!(
                "; {} not drawn: {call} shows {}",
                plural(left.len(), "span"),
                same.len()
            ));
            next = Some(call);
        }
        let mut answer = self.answer("changed", &[page], text, extra(&spans))?;
        answer.next = next;
        Ok(Looked { answer, seen })
    }

    /// One row per variant, five moments across each.
    fn variants(&self) -> Result<Looked, AgentError> {
        let set = self
            .scene
            .variant
            .as_ref()
            .or_else(|| {
                self.doc
                    .scenes
                    .iter()
                    .rev()
                    .find_map(|s| s.variant.as_ref())
            })
            .map(|variant| variant.set.clone())
            .ok_or_else(|| {
                AgentError::NotFound(format!("{} has no variants.", self.name(&self.scene.id)))
            })?;
        let members: Vec<(&Scene, &kino_schema::SceneVariant)> = self
            .doc
            .scenes
            .iter()
            .filter_map(|scene| Some((scene, scene.variant.as_ref()?)))
            .filter(|(_, variant)| variant.set == set)
            .collect();
        let shares = [0.1, 0.3, 0.5, 0.7, 0.92];
        let shots: Vec<Shot> = members
            .iter()
            .flat_map(|(scene, variant)| {
                // Deck variants compare openings: the first 8 s of each.
                let span = if variant.vary == "deck" {
                    scene.duration.min(8.0)
                } else {
                    scene.duration
                };
                shares.map(|share| {
                    let time = sec(span * share);
                    let picked = if variant.picked == Some(true) {
                        " (picked)"
                    } else {
                        ""
                    };
                    Shot::labeled(scene, time, format!("{}{picked} {time}s", variant.label))
                })
            })
            .collect();
        let page = self.page(&shots, TILE_LONG_EDGE, Some(shares.len()))?;
        let rows: Vec<String> = members
            .iter()
            .enumerate()
            .map(|(i, (scene, variant))| {
                let picked = if variant.picked == Some(true) {
                    " (picked)"
                } else {
                    ""
                };
                format!(
                    "{}. {} {}{picked}",
                    i + 1,
                    self.name(&scene.id),
                    variant.label
                )
            })
            .collect();
        let text = format!(
            "variants {set}: one row each, at 10/30/50/70/92%: {}.",
            rows.join("; ")
        );
        let listed: Vec<Value> = members
            .iter()
            .map(|(scene, variant)| json!({ "scene": self.name(&scene.id), "label": variant.label, "picked": variant.picked == Some(true) }))
            .collect();
        Ok(Looked {
            answer: self.answer(
                "variants",
                &[page],
                text,
                json!({ "set": set, "members": listed }),
            )?,
            seen: self.seen("all", "variants", &shots),
        })
    }

    // ---- source: the files themselves -------------------------------------------------------

    fn source(&self) -> Result<Looked, AgentError> {
        let answer = match self.text("layer") {
            None => self.every_clip()?,
            Some(raw) => match self.layer(raw) {
                Ok((scene, layer))
                    if matches!(layer.layer_type, LayerType::Video | LayerType::Image) =>
                {
                    if layer.layer_type == LayerType::Video && !self.input["times"].is_null() {
                        self.one_clip(&self.record(&layer.src)?)?
                    } else {
                        self.layer_source(scene, layer)?
                    }
                }
                Ok((_, layer)) => {
                    return Err(bad(format!(
                        "source needs a video or picture layer; {} is a {} layer (zoom shows any layer).",
                        self.name(&layer.id),
                        json!(layer.layer_type).as_str().unwrap_or("different")
                    )));
                }
                Err(not_found) => match self.record_named(raw) {
                    Some(record) => self.one_clip(&Clip::of(record).ok_or(not_found)?)?,
                    None => return Err(not_found),
                },
            },
        };
        Ok(Looked { answer, seen: None })
    }

    fn record(&self, src: &str) -> Result<Clip<'a>, AgentError> {
        self.records
            .iter()
            .filter(|record| record.src.as_deref() == Some(src))
            .find_map(Clip::of)
            .ok_or_else(|| {
                AgentError::NotFound(format!(
                    "{src} is not in kino's media library; import it with project {{action:\"import\", file}}."
                ))
            })
    }

    /// A clip by its file name (with or without the ending), id or address. This project's first.
    fn record_named(&self, raw: &str) -> Option<&'a MediaRecord> {
        record_named(self.records, self.project_id, raw)
    }

    fn one_clip(&self, clip: &Clip) -> Result<ToolResponse, AgentError> {
        let last = (clip.duration - 1.0 / 30.0).max(0.0);
        let times: Vec<f64> = match self.asked_times()? {
            Some(times) => times.iter().take(24).map(|t| sec(t.min(last))).collect(),
            None if clip.video => (0..SHEET_FRAMES)
                .map(|i| sec((i as f64 + 0.5) / SHEET_FRAMES as f64 * clip.duration))
                .collect(),
            None => vec![0.0],
        };
        let doc = clip.document();
        let scene = &doc.scenes[0];
        let shots: Vec<Shot> = times.iter().map(|&t| Shot::new(scene, t)).collect();
        let (w, h, _) = tile_size(scene.width, scene.height, TILE_LONG_EDGE);
        let tiles = self
            .draw(&doc, &shots, |_| TILE_LONG_EDGE)?
            .into_iter()
            .zip(&shots)
            .map(|(frame, shot)| tile(frame, shot.label.clone(), (w, h)))
            .collect::<Result<Vec<_>, _>>()?;
        let page = compose_sheet(&tiles, columns_for(tiles.len(), w, h), w, h)?;
        let text = format!(
            "source {}: file {} s.\nExact frames: times:[...] (file seconds). For a crop, add it as a layer and look {{mode:\"source\", layer, t}}.",
            clip.described(),
            listed(&times).replace(' ', ", ")
        );
        self.answer(
            "source",
            &[page],
            text,
            json!({ "file": clip.json(), "times": times }),
        )
    }

    /// source {ref:"F1"}: a scanned video's saved shot sheet (`footageSheet`), cut back into its
    /// stills and labeled F1.<shot> and its start. No video is opened: the scan keeps the stills.
    fn footage_sheet(&self, asked: &str) -> Result<ToolResponse, AgentError> {
        use crate::footage_finder::{
            Ref, SHEET_COLUMNS, SHEET_ROWS, call_text, candidates_of, clean_shot, footage_of,
            parse_ref, scan_call, shot_line, stamp, text_of,
        };
        let refused = |code: &str, message: String, next: String| {
            Ok(crate::footage_finder::refuse(code, message, Some(next)))
        };
        let list_call = call_text("library", &[("topic", json!("footage"))]);
        let footage = footage_of(self.state);
        let wanted = match parse_ref(asked) {
            Some(Ref::Code(code)) => Ref::Code(code),
            Some(Ref::Id(id)) => Ref::Id(id),
            _ => {
                return refused(
                    "bad_input",
                    "ref is a footage code such as F1 (library {topic:\"footage\"} lists them)."
                        .into(),
                    list_call,
                );
            }
        };
        let candidate = candidates_of(&footage).iter().find(|c| match &wanted {
            Ref::Code(code) => text_of(c.get("code")) == *code,
            Ref::Id(id) => text_of(c.get("id")) == *id,
            Ref::Top => false,
        });
        let Some(candidate) = candidate else {
            return match wanted {
                Ref::Code(code) => refused(
                    "not_found",
                    format!("{code} is not one of this video's footage candidates."),
                    list_call,
                ),
                _ => refused(
                    "not_found",
                    format!(
                        "{} is not scanned for this video yet: the scan saves its shot sheet.",
                        asked.trim()
                    ),
                    call_text(
                        "library",
                        &[("topic", json!("footage")), ("scan", json!(asked.trim()))],
                    ),
                ),
            };
        };
        let code = text_of(candidate.get("code"));
        let id = crate::footage_scans::scan_id_of(&text_of(candidate.get("id"))).to_string();
        let Some(scan) = crate::footage_scans::read_scan(self.data_dir, &id) else {
            return refused(
                "not_ready",
                format!("{code} is not scanned yet: the scan saves its shot sheet."),
                scan_call(&code),
            );
        };
        let shots: Vec<&Value> = scan["shots"].as_array().into_iter().flatten().collect();
        let by_number = |n: u64| shots.iter().find(|s| s["n"].as_u64() == Some(n)).copied();
        let order: Vec<u64> = scan["sheet"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_u64)
            .collect();
        let picture = (order.iter().any(|n| by_number(*n).is_some()))
            .then(|| crate::footage_scans::sheet_path(self.data_dir, &id))
            .flatten()
            .and_then(|path| image::open(path).ok())
            .map(|image| image.to_rgba8());
        let picks: Vec<Value> = shots
            .iter()
            .filter(|s| clean_shot(s))
            .take(crate::footage_take::IMPORT_PICKS)
            .map(|s| s["n"].clone())
            .collect();
        let next = if picks.is_empty() {
            list_call
        } else {
            crate::footage_take::import_call(&code, &picks)
        };
        let title: String = crate::footage_finder::one_line(
            &[
                text_of(candidate.get("title")),
                text_of(scan.get("title")),
                id.clone(),
            ]
            .into_iter()
            .find(|t| !t.is_empty())
            .unwrap_or_default(),
        )
        .chars()
        .take(70)
        .collect();
        let Some(picture) = picture else {
            let best: Vec<&&Value> = shots.iter().take(SHEET_COLUMNS * SHEET_ROWS).collect();
            let mut lines = vec![format!(
                "{code} \"{title}\" has no saved shot sheet (its stills could not be drawn). Its best shots:"
            )];
            lines.extend(best.iter().map(|s| shot_line(&code, s)));
            let numbers: Vec<Value> = best.iter().map(|s| s["n"].clone()).collect();
            let data = json!({ "mode": "source", "rev": self.rev, "ref": code, "id": id, "shots": numbers });
            return Ok(ToolResponse::ok(data, lines.join("\n")).with_next(next));
        };
        // scan.sheet lists the shot of each still in the jpg, in order; one with no shot is left out.
        let (tile_w, tile_h) = (
            picture.width() / SHEET_COLUMNS as u32,
            picture.height() / SHEET_ROWS as u32,
        );
        let mut tiles = Vec::new();
        let mut lines = Vec::new();
        let mut labels = Vec::new();
        for (index, n) in order.iter().enumerate().take(SHEET_COLUMNS * SHEET_ROWS) {
            let Some(shot) = by_number(*n) else {
                continue;
            };
            let (x, y) = (
                (index % SHEET_COLUMNS) as u32 * tile_w,
                (index / SHEET_COLUMNS) as u32 * tile_h,
            );
            let cut = image::imageops::crop_imm(&picture, x, y, tile_w, tile_h).to_image();
            let frame = RgbaFrameBuffer {
                width: tile_w,
                height: tile_h,
                data: cut.into_raw(),
            };
            let start = shot["start"].as_f64().unwrap_or(0.0);
            let label = format!("{code}.{n} {}", stamp(start));
            tiles.push(tile(frame, label.clone(), (tile_w, tile_h))?);
            lines.push(shot_line(&code, shot));
            labels.push(label);
        }
        let count = tiles.len();
        let page = compose_sheet(&tiles, SHEET_COLUMNS.min(count.max(1)), tile_w, tile_h)?;
        let mut text = vec![format!(
            "{code} \"{title}\" shot sheet: the best {count} shot{}, each labeled with its code and start in the video:",
            if count == 1 { "" } else { "s" }
        )];
        text.extend(lines);
        text.push("Import the ones that fit by code (options {shots:[n, …]}).".into());
        Ok(self
            .answer(
                "source",
                &[page],
                text.join("\n"),
                json!({ "ref": code, "id": id, "labels": labels }),
            )?
            .with_next(next))
    }

    /// Every clip and picture of the project, one row each.
    fn every_clip(&self) -> Result<ToolResponse, AgentError> {
        if let Some(found) = self.text("ref") {
            return self.footage_sheet(found);
        }
        let mut layers: Vec<(&str, String)> = Vec::new();
        for layer in self.doc.scenes.iter().flat_map(|scene| &scene.layers) {
            if matches!(layer.layer_type, LayerType::Video | LayerType::Image) {
                layers.push((&layer.src, self.name(&layer.id)));
            }
        }
        let used: HashSet<&str> = layers.iter().map(|(src, _)| *src).collect();
        let mut clips: Vec<Clip> = self
            .records
            .iter()
            .filter(|record| {
                media_allowed_in(record, self.project_id)
                    || record.src.as_deref().is_some_and(|src| used.contains(src))
            })
            .filter_map(Clip::of)
            .collect();
        if clips.is_empty() {
            return Err(AgentError::NotFound(
                "No clips or pictures in this project yet: project {action:\"import\", file} brings one in."
                    .to_string(),
            ));
        }
        clips.sort_by_key(|clip| clip.name.to_lowercase());
        let pages = clips.len().div_ceil(CLIPS_A_PAGE);
        let page = (self.input["page"].as_u64().unwrap_or(1) as usize).clamp(1, pages);
        let first = (page - 1) * CLIPS_A_PAGE;

        let mut rows = Vec::new();
        let mut lines = Vec::new();
        for (index, clip) in clips.iter().enumerate().skip(first).take(CLIPS_A_PAGE) {
            let doc = clip.document();
            let scene = &doc.scenes[0];
            let times: Vec<f64> = if clip.video {
                (0..CLIP_FRAMES)
                    .map(|i| sec((i as f64 + 0.5) / CLIP_FRAMES as f64 * clip.duration))
                    .collect()
            } else {
                vec![0.0]
            };
            let shots: Vec<Shot> = times.iter().map(|&t| Shot::new(scene, t)).collect();
            let scale = f64::from(CLIP_HEIGHT) / scene.height;
            let edge = (scene.width.max(scene.height) * scale).round() as u32;
            let on: Vec<&str> = layers
                .iter()
                .filter(|(src, _)| *src == clip.src)
                .map(|(_, name)| name.as_str())
                .collect();
            let used_by = if on.is_empty() {
                "not used".to_string()
            } else {
                on.join(", ")
            };
            let header = format!("{} {} - {used_by}", index + 1, clip.described());
            rows.push((
                header.clone(),
                clip.video,
                self.draw(&doc, &shots, |_| edge)?,
                times,
            ));
            lines.push(header);
        }
        let width = rows
            .iter()
            .map(|(header, _, frames, _)| {
                let pictures: u32 = frames.iter().map(|frame| frame.width + 4).sum();
                pictures.max(LookCanvas::measure_text(header, 1) + 8)
            })
            .max()
            .unwrap_or(1)
            .min(PAGE_WIDTH);
        let row_height = CLIP_HEIGHT + 20;
        let mut canvas = LookCanvas::dark(width, row_height * rows.len() as u32)?;
        for (index, (header, video, frames, times)) in rows.iter().enumerate() {
            let top = index as u32 * row_height;
            canvas.draw_text(header, 4, top as i32 + 5, 1, WHITE);
            let mut x = 0;
            for (frame, time) in frames.iter().zip(times) {
                let y = top + 18;
                canvas.draw_rgba(frame, None, x as i32, y as i32, frame.width, frame.height)?;
                if *video {
                    canvas.draw_tile_badge(&format!("{time}s"), x, y + frame.height, 1);
                }
                x += frame.width + 4;
            }
        }
        // The best moments, ranked once the clips are measured (look {mode:"heroes"}).
        lines.extend(self.heroes.iter().cloned());
        let mut text = format!(
            "source: {}{}\n{}\nOne clip: look {{mode:\"source\", layer:\"<file or layer>\", times:[...]}} (file seconds).",
            plural(clips.len(), "file"),
            if pages > 1 {
                format!(", page {page} of {pages}")
            } else {
                String::new()
            },
            lines.join("\n")
        );
        if page < pages {
            text.push_str(&format!(" Next page: page:{}.", page + 1));
        }
        let files: Vec<Value> = clips.iter().map(Clip::json).collect();
        let extra = json!({ "files": files, "page": page, "pageCount": pages });
        self.answer("source", &[canvas.into_rgba()], text, extra)
    }

    /// A layer's whole file at that moment with the part the video shows outlined, beside the
    /// video's own frame.
    fn layer_source(&self, scene: &'a Scene, layer: &Layer) -> Result<ToolResponse, AgentError> {
        let clip = self.record(&layer.src)?;
        let middle = match kino_anim::media_playback_range(layer, scene.duration) {
            Some(range) => (range.start + range.end) / 2.0,
            None => scene.duration / 2.0,
        };
        let time = self.moment(scene)?.unwrap_or(sec(middle));
        let file_time = sec(media_frame_state(layer, time).source_time);

        let evaluated = evaluate_scene(scene, time).unwrap_or_else(|_| scene.clone());
        let at = evaluated
            .layers
            .iter()
            .find(|item| item.id == layer.id)
            .unwrap_or(layer);
        let name = self.name(&layer.id);
        let no_size = || {
            bad(format!(
                "{name} has no size at {time}s, so it shows no part of its file."
            ))
        };
        let back = world_matrix_of(at, &evaluated.layers)
            .inverse()
            .filter(|_| at.width > 0.0 && at.height > 0.0)
            .ok_or_else(no_size)?;
        // A clip keeps its shape inside its layer's box; a picture fills it.
        let (shown_w, shown_h) = if clip.video {
            let scale = (at.width / clip.width).min(at.height / clip.height);
            (clip.width * scale, clip.height * scale)
        } else {
            let scale = (at.width / clip.width).max(at.height / clip.height);
            (clip.width * scale, clip.height * scale)
        };
        let (left, top) = ((at.width - shown_w) / 2.0, (at.height - shown_h) / 2.0);
        let corners = [
            (0.0, 0.0),
            (scene.width, 0.0),
            (scene.width, scene.height),
            (0.0, scene.height),
        ]
        .map(|(x, y)| {
            let p = back.transform_point(x, y);
            ((p.x - left) / shown_w, (p.y - top) / shown_h)
        });
        let shown = clip_to_unit(&corners);
        if shown.is_empty() {
            return Err(bad(format!(
                "{name} is outside the scene at {time}s, so it shows no part of its file."
            )));
        }
        let edge = |pick: fn(&(f64, f64)) -> f64, join: fn(f64, f64) -> f64| {
            let end = shown.iter().map(pick).reduce(join).unwrap_or(0.0);
            (end * 100.0).round() + 0.0 // Never "-0".
        };
        let (x0, x1) = (edge(|c| c.0, f64::min), edge(|c| c.0, f64::max));
        let (y0, y1) = (edge(|c| c.1, f64::min), edge(|c| c.1, f64::max));

        let doc = clip.document();
        let edge = self.width().unwrap_or(640).clamp(320, FRAME_EDGE);
        let file = self
            .draw(&doc, &[Shot::new(&doc.scenes[0], file_time)], |_| edge)?
            .remove(0);
        let result_edge = scene.width.max(scene.height) / scene.height * f64::from(file.height);
        let result = self
            .draw(self.doc, &[Shot::new(scene, time)], |_| {
                (result_edge.round() as u32).clamp(2, FRAME_EDGE)
            })?
            .remove(0);
        let gap = 8;
        let mut canvas = LookCanvas::dark(
            file.width + gap + result.width,
            file.height.max(result.height),
        )?;
        canvas.draw_rgba(&file, None, 0, 0, file.width, file.height)?;
        let outline: Vec<[f32; 2]> = shown
            .iter()
            .map(|(x, y)| {
                [
                    (x * f64::from(file.width)) as f32,
                    (y * f64::from(file.height)) as f32,
                ]
            })
            .collect();
        canvas.stroke_polygon(&outline, 3.0, YELLOW, Some(&[8.0, 5.0]));
        let x = file.width + gap;
        canvas.draw_rgba(&result, None, x as i32, 0, result.width, result.height)?;
        canvas.draw_tile_badge(&format!("file {file_time}s"), 0, file.height, 1);
        canvas.draw_tile_badge(&format!("video {time}s"), x, result.height, 1);

        let text = format!(
            "source {name} @{time}s: file {file_time} s of {}\ncrop: x {x0}-{x1}%, y {y0}-{y1}% of the source (dashed); the result is on the right",
            clip.described()
        );
        let extra = json!({
            "layer": name, "t": time, "file": clip.json(), "fileTime": file_time,
            "crop": [x0, y0, x1, y1],
        });
        let mut response = self.answer("source", &[canvas.into_rgba()], text, extra)?;
        // The look is written down for the stop asks' crop and ask lines (recordSourceLook), in
        // the call's one bookkeeping write (service.rs).
        if let (Some(seen), Some(data)) = (
            crate::stop_lines::source_look_seen(layer, time),
            response.data.as_object_mut(),
        ) {
            data.insert(crate::stop_lines::SOURCE_LOOK_KEY.to_string(), seen);
        }
        Ok(response)
    }

    // ---- where a layer is -------------------------------------------------------------------

    /// The part of the scene `layer` is drawn in at any of `times`, with a 24 px margin.
    fn crop_of(&self, scene: &Scene, layer: &Layer, times: &[f64]) -> Result<Crop, AgentError> {
        let fonts = self.fonts();
        let mut area: Option<BoundingBox> = None;
        for &time in times {
            let evaluated = evaluate_scene(scene, time).unwrap_or_else(|_| scene.clone());
            let Some(at) = evaluated.layers.iter().find(|item| item.id == layer.id) else {
                continue;
            };
            let mut own = BoundingBox::new(0.0, 0.0, at.width, at.height);
            // Letters can be drawn past a text layer's box.
            if at.layer_type == LayerType::Text
                && let Some(ink) = ink_box(at, Some(&fonts))
            {
                let ink = BoundingBox::new(ink.x0, ink.y0, ink.width(), ink.height());
                own = own.union(ink);
            }
            let shown = own
                .transform(world_matrix_of(at, &evaluated.layers))
                .expand(24.0);
            let (x0, y0) = (shown.x.max(0.0), shown.y.max(0.0));
            let x1 = shown.right().min(scene.width);
            let y1 = shown.bottom().min(scene.height);
            if x1 - x0 < 1.0 || y1 - y0 < 1.0 {
                continue;
            }
            let part = BoundingBox::new(x0, y0, x1 - x0, y1 - y0);
            area = Some(area.map_or(part, |area| area.union(part)));
        }
        let area = area.ok_or_else(|| {
            bad(format!(
                "{} is outside the scene at {}s, so there is nothing to zoom into. Look at a frame instead.",
                self.name(&layer.id),
                listed(times).replace(' ', "s, ")
            ))
        })?;
        let (x, y) = (area.x.floor(), area.y.floor());
        Ok(Crop {
            x,
            y,
            width: (area.right().ceil() - x).max(1.0),
            height: (area.bottom().ceil() - y).max(1.0),
        })
    }
}

/// A clip by its file name (with or without the ending), id or address. This project's first.
pub(crate) fn record_named<'r>(
    records: &'r [MediaRecord],
    project_id: &str,
    raw: &str,
) -> Option<&'r MediaRecord> {
    let bare = |name: &str| {
        let lower = name.to_lowercase();
        Path::new(&lower)
            .file_stem()
            .map_or(lower.clone(), |stem| stem.to_string_lossy().into_owned())
    };
    let wanted = raw.to_lowercase();
    let named = |record: &&MediaRecord| {
        record.id.to_lowercase() == wanted
            || record.src.as_deref() == Some(raw)
            || record
                .name
                .as_deref()
                .is_some_and(|name| name.to_lowercase() == wanted || bare(name) == bare(raw))
    };
    let mut found: Vec<&MediaRecord> = records.iter().filter(named).collect();
    found.sort_by_key(|record| !media_allowed_in(record, project_id));
    found.first().copied()
}

/// A media file as `source` draws it.
struct Clip<'a> {
    src: &'a str,
    name: &'a str,
    width: f64,
    height: f64,
    duration: f64,
    video: bool,
}

impl<'a> Clip<'a> {
    fn of(record: &'a MediaRecord) -> Option<Self> {
        let number = |key: &str| record.extra.get(key).and_then(Value::as_f64);
        let mime = record.mime.as_deref().unwrap_or_default();
        let duration = number("duration").unwrap_or(0.0);
        let video = mime.starts_with("video/") && duration > 0.0;
        let size = number("width").zip(number("height"));
        let (width, height) = size.filter(|(w, h)| *w > 0.0 && *h > 0.0)?;
        (video || mime.starts_with("image/")).then_some(())?;
        Some(Self {
            src: record.src.as_deref()?,
            name: record.name.as_deref().unwrap_or(&record.id),
            width,
            height,
            duration,
            video,
        })
    }

    /// The file alone in a scene of its own size.
    fn document(&self) -> Document {
        let kind = if self.video {
            LayerType::Video
        } else {
            LayerType::Image
        };
        let mut layer = kino_schema::create_layer(kind);
        (layer.x, layer.y, layer.width, layer.height) = (0.0, 0.0, self.width, self.height);
        layer.src = self.src.to_string();
        layer.name = self.name.to_string();
        layer.volume = 0.0;
        if self.video {
            layer.media_source_duration = self.duration;
        }
        let mut doc = kino_schema::create_document();
        let scene = &mut doc.scenes[0];
        (scene.width, scene.height) = (self.width, self.height);
        scene.duration = if self.video { self.duration } else { 1.0 };
        scene.layers = vec![layer];
        doc
    }

    fn described(&self) -> String {
        let length = if self.video {
            format!(", {} s", sec(self.duration))
        } else {
            String::new()
        };
        format!("{} ({}x{}{length})", self.name, self.width, self.height)
    }

    fn json(&self) -> Value {
        json!({
            "src": self.src, "name": self.name, "width": self.width, "height": self.height,
            "duration": self.duration,
        })
    }
}

fn scene_in<'a>(doc: &'a Document, id: &str) -> Option<&'a Scene> {
    doc.scenes.iter().find(|scene| scene.id == id)
}

/// When a layer is fully in: just after its first entrance, or the middle of the scene.
fn settled_time(layer: &Layer, scene: &Scene, fonts: &FontRegistry) -> f64 {
    let entrance = layer.animations.iter().find(|a| a.kind_str() == "in");
    let end = entrance.and_then(|animation| {
        let length = animation_playback_length(layer, animation, Some(fonts)).ok()?;
        Some(animation.start() + length + 0.05)
    });
    sec(end.unwrap_or(scene.duration / 2.0).min(scene.duration))
}

fn labeled_frames<'a>(scene: &'a Scene, times: &[f64], rate: f64) -> Vec<Shot<'a>> {
    times
        .iter()
        .map(|&t| Shot::labeled(scene, t, format!("{t:.2}s f{}", (t * rate).round())))
        .collect()
}

/// A tile of exactly `size`: a frame of another shape keeps its shape, on a dark ground.
pub(crate) fn tile(
    frame: RgbaFrameBuffer,
    label: String,
    size: (u32, u32),
) -> Result<LookTile, AgentError> {
    let same = frame.width.abs_diff(size.0) <= 1 && frame.height.abs_diff(size.1) <= 1;
    let frame = if same {
        frame
    } else {
        let (w, h) = fit::contain_size((frame.width, frame.height), size.0, size.1);
        let mut canvas = LookCanvas::dark(size.0, size.1)?;
        let (x, y) = ((size.0 - w.min(size.0)) / 2, (size.1 - h.min(size.1)) / 2);
        canvas.draw_rgba(&frame, None, x as i32, y as i32, w, h)?;
        canvas.into_rgba()
    };
    Ok(LookTile {
        frame,
        label,
        crop: None,
    })
}

/// Letters across and numbers down a layer's own box, following its move, scale and rotation.
fn draw_grid(
    canvas: &mut LookCanvas,
    (width, height): (f64, f64),
    (columns, rows): (usize, usize),
    place: impl Fn(f64, f64) -> (f32, f32),
) {
    let column = |n: f64| width * n / columns as f64;
    let row = |n: f64| height * n / rows as f64;
    for (thick, color) in [(3.0, [0, 0, 0, 140]), (1.0, [0xff, 0x2f, 0xd6, 0xff])] {
        for n in 0..=columns {
            let (a, b) = (
                place(column(n as f64), 0.0),
                place(column(n as f64), height),
            );
            canvas.stroke_line(a.0, a.1, b.0, b.1, thick, color, None);
        }
        for n in 0..=rows {
            let (a, b) = (place(0.0, row(n as f64)), place(width, row(n as f64)));
            canvas.stroke_line(a.0, a.1, b.0, b.1, thick, color, None);
        }
    }
    let mut write = |label: &str, at: (f32, f32)| {
        let (x, y) = (at.0 as i32 - 5, at.1 as i32 - 7);
        canvas.draw_text(label, x + 1, y + 1, 2, [0, 0, 0, 0xff]);
        canvas.draw_text(label, x, y, 2, [0xff, 0x2f, 0xd6, 0xff]);
    };
    for n in 0..columns {
        let letter = char::from(b'A' + n as u8).to_string();
        write(&letter, place(column(n as f64 + 0.5), row(0.5)));
    }
    for n in 1..rows {
        write(
            &(n + 1).to_string(),
            place(column(0.5), row(n as f64 + 0.5)),
        );
    }
}

impl Crop {
    /// This crop in the pixels of `frame`, a drawing of a scene `scene_width` wide.
    fn in_frame(&self, frame: &RgbaFrameBuffer, scene_width: f64) -> CropRect {
        let scale = f64::from(frame.width) / scene_width;
        let x = ((self.x * scale).floor() as u32).min(frame.width - 1);
        let y = ((self.y * scale).floor() as u32).min(frame.height - 1);
        let right = (((self.x + self.width) * scale).ceil() as u32).min(frame.width);
        let bottom = (((self.y + self.height) * scale).ceil() as u32).min(frame.height);
        CropRect {
            x,
            y,
            width: right.saturating_sub(x).max(1),
            height: bottom.saturating_sub(y).max(1),
        }
    }
}

fn rounded(times: &[f64]) -> Vec<f64> {
    times.iter().map(|&t| sec(t)).collect()
}

fn listed(times: &[f64]) -> String {
    let times: Vec<String> = times.iter().map(|&t| sec(t).to_string()).collect();
    times.join(" ")
}

fn numbered(times: &[f64]) -> String {
    let times: Vec<String> = times
        .iter()
        .enumerate()
        .map(|(i, &t)| format!("{}={}s", i + 1, sec(t)))
        .collect();
    times.join(" ")
}

fn plural(count: usize, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}
