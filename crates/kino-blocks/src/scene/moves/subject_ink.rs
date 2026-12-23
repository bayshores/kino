//! Where a push into one of your layers can fill the frame (push-through-type): the layer's box as
//! drawn, an `inside(x, y)` test of what it draws, and the point where a push fills the frame
//! soonest, in the layer's own pixels at scale 1.
//!
//! Text: each letter's ink. Paths and shapes: their filled outline. Pictures: their alpha grid
//! when kino could read the file (else the whole box). Clips: the whole box. Groups: their parts,
//! each through its own place and scale.
use super::ink::{AlphaGrid, InkPoint, OutlineInk, cover_scale, glyph_inside, ink_point};
use super::text::{lay_out, resized};
use crate::BlocksError;
use crate::scene::style::Frame;
use kino_anim::{EvalContext, evaluate_layer};
use kino_geom::{
    Contour, EllipseSpec, ParametricShape, RectangleSpec, StarSpec, parse_path, shape_contours,
};
use kino_schema::{Layer, LayerType};
use kino_text::{FontRegistry, TextUnitMode, text_units};

/// How many straight pieces each curve of an outline is cut into.
const STEPS: u32 = 8;

type Inside = Box<dyn Fn(f64, f64) -> bool>;

/// What the ink of a layer is measured against: the scene's layers, the moment, the fonts, the
/// frame a push must fill, and the alpha grids of the pictures kino could read.
pub struct Surroundings<'a> {
    pub layers: &'a [Layer],
    pub time: f64,
    pub fonts: &'a FontRegistry,
    pub frame: Frame,
    pub alpha: &'a dyn Fn(&str) -> Option<&'a AlphaGrid>,
}

/// The ink of one layer at one moment.
pub struct Ink {
    /// The layer as drawn then (a text sized to its words).
    pub state: Layer,
    /// Where a push fills the frame soonest; its `need` is the scale of the layer at which the
    /// frame, centered there, is all ink.
    pub best: Option<InkPoint>,
    /// Text only: each letter's best point.
    pub letters: Vec<Option<InkPoint>>,
    /// False when the layer's see-through parts are not known.
    pub measured: bool,
    inside: Inside,
}

impl Ink {
    /// Whether a point (in the layer's own pixels) is on ink.
    pub fn inside(&self, x: f64, y: f64) -> bool {
        (self.inside)(x, y)
    }
}

/// Closed polygons (pixels) from cubic contours, each cubic cut into `STEPS` pieces.
fn polygons_of(contours: &[Contour], scale_x: f64, scale_y: f64) -> Vec<Vec<[f64; 2]>> {
    contours
        .iter()
        .filter(|contour| !contour.segments.is_empty())
        .map(|contour| {
            let mut at = contour.start;
            let mut points = vec![[at[0] * scale_x, at[1] * scale_y]];
            for segment in &contour.segments {
                for step in 1..=STEPS {
                    let t = f64::from(step) / f64::from(STEPS);
                    let value = |axis: usize| {
                        (1.0 - t).powi(3) * at[axis]
                            + 3.0 * (1.0 - t).powi(2) * t * segment.c1[axis]
                            + 3.0 * (1.0 - t) * t * t * segment.c2[axis]
                            + t.powi(3) * segment.end[axis]
                    };
                    points.push([value(0) * scale_x, value(1) * scale_y]);
                }
                at = segment.end;
            }
            points
        })
        .collect()
}

/// A layer as drawn at `time`: its own animations applied, a text sized to its words.
pub(crate) fn drawn_state(
    layer: &Layer,
    time: f64,
    fonts: &FontRegistry,
) -> Result<Layer, BlocksError> {
    let state = evaluate_layer(layer, time, &EvalContext::layer_default())
        .map_err(|problem| BlocksError::InvalidInput(format!("layer {}: {problem}", layer.id)))?;
    Ok(if layer.layer_type == LayerType::Text {
        resized(&state, fonts)
    } else {
        state
    })
}

/// The ink of `layer` at the surroundings' time.
pub fn subject_ink(layer: &Layer, around: &Surroundings) -> Result<Ink, BlocksError> {
    let state = drawn_state(layer, around.time, around.fonts)?;
    match layer.layer_type {
        LayerType::Text => text_ink(state, around),
        LayerType::Path | LayerType::Rectangle | LayerType::Ellipse | LayerType::Star => {
            outline_ink(layer, state, around.frame)
        }
        LayerType::Image => picture_ink(state, around),
        LayerType::Video if (around.alpha)(&state.src).is_some() => picture_ink(state, around),
        LayerType::Group => group_ink(layer, state, around),
        _ => {
            let measured = layer.layer_type == LayerType::Video;
            Ok(whole_ink(state, around.frame, measured))
        }
    }
}

/// The whole box as ink, when nothing finer is known.
fn whole_ink(state: Layer, frame: Frame, measured: bool) -> Ink {
    let (width, height) = (state.width, state.height);
    let inside = move |x: f64, y: f64| x >= 0.0 && y >= 0.0 && x <= width && y <= height;
    let need = cover_scale(&inside, width / 2.0, height / 2.0, frame, 1.0);
    let best = InkPoint {
        x: width / 2.0,
        y: height / 2.0,
        width: 0.0,
        height: 0.0,
        need: need.unwrap_or(f64::INFINITY),
    };
    Ink {
        state,
        best: Some(best),
        letters: Vec::new(),
        measured,
        inside: Box::new(inside),
    }
}

/// A text's ink is its letters' outlines.
fn text_ink(state: Layer, around: &Surroundings) -> Result<Ink, BlocksError> {
    let layout = lay_out(&state, around.fonts)?;
    let units: Vec<_> = text_units(&layout, TextUnitMode::Letters)
        .into_iter()
        .filter(|unit| !unit.text.trim().is_empty())
        .collect();
    let tests: Vec<_> = units
        .iter()
        .flat_map(|unit| &unit.glyphs)
        .map(glyph_inside)
        .collect();
    let letters: Vec<Option<InkPoint>> = units
        .iter()
        .map(|unit| {
            let points = unit
                .glyphs
                .iter()
                .filter_map(|glyph| ink_point(glyph, around.frame));
            points.min_by(|a, b| a.need.total_cmp(&b.need))
        })
        .collect();
    let best = letters
        .iter()
        .flatten()
        .min_by(|a, b| a.need.total_cmp(&b.need))
        .copied();
    Ok(Ink {
        state,
        best,
        letters,
        measured: true,
        inside: Box::new(move |x, y| tests.iter().any(|test| test(x, y))),
    })
}

/// The contours a path or a parametric shape draws, in its own pixels.
fn contours_of(layer: &Layer, state: &Layer) -> Result<Vec<Contour>, BlocksError> {
    let found = match layer.layer_type {
        LayerType::Path => parse_path(&state.path),
        LayerType::Rectangle => shape_contours(&ParametricShape::Rectangle(RectangleSpec {
            width: state.width,
            height: state.height,
            radius: state.radius,
            corner_radii: state.corner_radii,
        })),
        LayerType::Ellipse => shape_contours(&ParametricShape::Ellipse(EllipseSpec {
            width: state.width,
            height: state.height,
            donut: state.donut,
            sweep: state.sweep,
            start_angle: state.start_angle,
        })),
        _ => shape_contours(&ParametricShape::Star(StarSpec {
            width: state.width,
            height: state.height,
            spikes: state.spikes,
            star_thickness: state.star_thickness,
        })),
    };
    found.map_err(|error| BlocksError::Recipe(format!("layer {}: {error}", layer.id)))
}

/// A path or a shape's ink is its filled outline.
fn outline_ink(layer: &Layer, state: Layer, frame: Frame) -> Result<Ink, BlocksError> {
    // A path drawn as a line only (no fill) has no inside to push into: its box stands in.
    if layer.layer_type == LayerType::Path && (!state.fill_enabled || state.path.trim().is_empty())
    {
        return Ok(whole_ink(state, frame, false));
    }
    let contours = contours_of(layer, &state)?;
    let bounds = state.path_bounds.as_ref();
    let stretch = |size: f64, drawn: Option<f64>| match drawn {
        Some(drawn) if layer.layer_type == LayerType::Path && drawn > 0.0 => size / drawn,
        _ => 1.0,
    };
    let across = stretch(state.width, bounds.map(|bounds| bounds.width));
    let down = stretch(state.height, bounds.map(|bounds| bounds.height));
    let ink = OutlineInk::of(polygons_of(&contours, across, down), frame);
    Ok(Ink {
        state,
        best: ink.best,
        letters: Vec::new(),
        measured: true,
        inside: Box::new(move |x, y| ink.inside(x, y)),
    })
}

/// A picture's ink is the opaque cells of its alpha grid, when kino could read the file.
fn picture_ink(state: Layer, around: &Surroundings) -> Result<Ink, BlocksError> {
    let Some(grid) = (around.alpha)(&state.src) else {
        return Ok(whole_ink(state, around.frame, false));
    };
    let (width, height) = (state.width, state.height);
    let best = grid.best(width, height, around.frame);
    let grid = grid.clone();
    Ok(Ink {
        state,
        best,
        letters: Vec::new(),
        measured: true,
        inside: Box::new(move |x, y| grid.inside(width, height, x, y)),
    })
}

/// One part of a group: its ink through its own place and scale (about its center) in the group's
/// pixels. A turned part counts as not measured, and as no ink.
struct Part {
    ink: Ink,
}

impl Part {
    fn turned(&self) -> bool {
        self.ink.state.rotation.abs() > 0.01
    }

    fn measured(&self) -> bool {
        self.ink.measured && !self.turned()
    }

    /// The part's own pixels for a point in the group's pixels.
    fn to_part(&self, x: f64, y: f64) -> (f64, f64) {
        let state = &self.ink.state;
        let (w, h) = (state.width, state.height);
        let share = |scale: f64| if scale == 0.0 { 1.0 } else { scale };
        (
            w / 2.0 + (x - state.x - w / 2.0) / share(state.scale_x),
            h / 2.0 + (y - state.y - h / 2.0) / share(state.scale_y),
        )
    }

    fn inside(&self, x: f64, y: f64) -> bool {
        if self.turned() {
            return false;
        }
        let (x, y) = self.to_part(x, y);
        self.ink.inside(x, y)
    }

    /// The part's best point in the group's pixels.
    fn best(&self) -> Option<InkPoint> {
        let point = self.ink.best?;
        if self.turned() {
            return None;
        }
        let state = &self.ink.state;
        let (w, h) = (state.width, state.height);
        let smallest = state.scale_x.abs().min(state.scale_y.abs());
        Some(InkPoint {
            x: state.x + w / 2.0 + (point.x - w / 2.0) * state.scale_x,
            y: state.y + h / 2.0 + (point.y - h / 2.0) * state.scale_y,
            need: point.need / smallest,
            ..point
        })
    }
}

/// A group's ink is its parts' ink, each through its own place and scale.
fn group_ink(layer: &Layer, state: Layer, around: &Surroundings) -> Result<Ink, BlocksError> {
    let mut parts = Vec::new();
    for child in around.layers.iter().filter(|entry| {
        entry.parent_id.as_deref() == Some(layer.id.as_str())
            && entry.layer_type != LayerType::Audio
            && entry.visible
            && !entry.is_mask
    }) {
        parts.push(Part {
            ink: subject_ink(child, around)?,
        });
    }
    let best = parts
        .iter()
        .filter_map(Part::best)
        .min_by(|a, b| a.need.total_cmp(&b.need));
    let measured = parts.iter().all(Part::measured);
    Ok(Ink {
        state,
        best,
        letters: Vec::new(),
        measured,
        inside: Box::new(move |x, y| parts.iter().any(|part| part.inside(x, y))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_cutout_uses_alpha_grid_when_provided_and_falls_back_otherwise() {
        let mut layer = kino_schema::create_layer_with_id(LayerType::Video, "cutout-v");
        layer.src = "/api/media/cutout-v.webm".to_string();
        layer.width = 600.0;
        layer.height = 400.0;
        let fonts = FontRegistry::with_bundled();
        let frame = Frame {
            width: 1920.0,
            height: 1080.0,
        };
        // Solid only in the bottom-right quadrant of an 8x8 grid.
        let mut solid = vec![false; 64];
        for row in 4..8 {
            for col in 4..8 {
                solid[row * 8 + col] = true;
            }
        }
        let grid = AlphaGrid {
            columns: 8,
            rows: 8,
            solid,
        };
        let with_grid = subject_ink(
            &layer,
            &Surroundings {
                layers: std::slice::from_ref(&layer),
                time: 0.0,
                fonts: &fonts,
                frame,
                alpha: &|src| (src == layer.src).then_some(&grid),
            },
        )
        .expect("with grid");
        let best = with_grid.best.expect("best point in opaque quadrant");
        assert!(best.x > 300.0 && best.y > 200.0, "got {best:?}");
        assert!(!with_grid.inside(50.0, 50.0));
        assert!(with_grid.inside(450.0, 300.0));

        // Without an alpha grid, falls back to the full box centered at (300, 200).
        let fallback = subject_ink(
            &layer,
            &Surroundings {
                layers: std::slice::from_ref(&layer),
                time: 0.0,
                fonts: &fonts,
                frame,
                alpha: &|_| None,
            },
        )
        .expect("without grid");
        let center = fallback.best.expect("center point");
        assert!((center.x - 300.0).abs() < 1e-6 && (center.y - 200.0).abs() < 1e-6);
    }
}
