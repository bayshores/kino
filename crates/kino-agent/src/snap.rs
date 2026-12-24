//! Lines that layers share: the `snap` op moves a layer onto the nearest edge or center of
//! another layer, and an edit's receipt names a layer left a few pixels off one. The agent
//! chooses: a layer moves only when `snap` is sent.

use kino_geom::RectEdges;
use kino_ops::{alignment_distance, layer_world_box};
use kino_schema::{Document, Layer, LayerType, Scene, TextAlign, TextResize};
use kino_text::FontRegistry;
use serde_json::{Value, json};

/// How far `snap` reaches on a 1080p frame, in pixels, when the agent gives no `reach`.
pub const REACH: f64 = 24.0;
/// On a 1080p frame, closer than this counts as lined up.
const ON_LINE: f64 = 1.0;
/// On a 1080p frame, further off than this looks meant, so the receipt says nothing.
const NEAR: f64 = 10.0;
/// The most layers one receipt names.
const MOST: usize = 2;
/// A layer covering this share of the frame both ways is a background: nothing lines up with it.
const BACKGROUND: f64 = 0.9;

const ACROSS: [&str; 3] = ["left", "center", "right"];
const DOWN: [&str; 3] = ["top", "middle", "bottom"];

/// Something a layer can line up with.
pub struct Target {
    /// The layer's id, or `None` for the frame.
    pub id: Option<String>,
    pub name: String,
    pub edges: RectEdges,
    lines: [&'static [&'static str]; 2],
}

/// The nearest line on one axis.
#[derive(Clone, Copy)]
pub struct Line<'a> {
    pub align: &'static str,
    /// Pixels to move by, along that axis.
    pub by: f64,
    pub target: &'a Target,
}

/// The lines of a layer that a person sees: a text in a box of a set width shows only the side
/// it is written from.
fn lines_of(layer: &Layer) -> [&'static [&'static str]; 2] {
    if layer.layer_type != LayerType::Text || layer.text_resize == TextResize::WidthHeight {
        return [&ACROSS, &DOWN];
    }
    let across: &'static [&'static str] = match layer.text_align {
        TextAlign::Left => &["left"],
        TextAlign::Center => &["center"],
        TextAlign::Right => &["right"],
    };
    [across, &DOWN]
}

fn is_inside(layer: &Layer, of: &str, layers: &[Layer]) -> bool {
    let mut parent = layer.parent_id.as_deref();
    // As many steps as there are layers, so a loop of parents ends.
    for _ in 0..layers.len() {
        match parent {
            None => return false,
            Some(id) if id == of => return true,
            Some(id) => {
                parent = layers
                    .iter()
                    .find(|l| l.id == id)
                    .and_then(|l| l.parent_id.as_deref());
            }
        }
    }
    false
}

/// A layer that is seen, square to the frame.
fn is_plain(layer: &Layer) -> bool {
    layer.visible
        && !layer.is_mask
        && !matches!(layer.layer_type, LayerType::Audio | LayerType::Camera)
        && layer.rotation % 90.0 == 0.0
}

/// Every layer that `id` could line up with (on screen at some of the same time, not a
/// background, not its own group or parts), except `skip`; then the middle of the frame.
pub fn targets(
    scene: &Scene,
    layers: &[Layer],
    scenes: &[Scene],
    fonts: Option<&FontRegistry>,
    id: &str,
    skip: &[String],
) -> Vec<Target> {
    let Some(layer) = layers.iter().find(|l| l.id == id) else {
        return Vec::new();
    };
    let shown = kino_anim::shown_in(scene, layer);
    let mut found: Vec<Target> = layers
        .iter()
        .filter(|other| {
            other.id != id
                && !skip.contains(&other.id)
                && is_plain(other)
                && !is_inside(other, id, layers)
                && !is_inside(layer, &other.id, layers)
                && matches!((shown, kino_anim::shown_in(scene, other)),
                    (Some(a), Some(b)) if a.0 < b.1 && b.0 < a.1)
        })
        .filter_map(|other| {
            let edges = layer_world_box(other, layers, scenes, fonts);
            let (w, h) = (edges.right - edges.left, edges.bottom - edges.top);
            let background = w >= scene.width * BACKGROUND && h >= scene.height * BACKGROUND;
            (w > 0.0 && h > 0.0 && !background).then(|| Target {
                id: Some(other.id.clone()),
                name: other.name.clone(),
                edges,
                lines: lines_of(other),
            })
        })
        .collect();
    found.push(Target {
        id: None,
        name: "the frame".to_string(),
        edges: RectEdges {
            left: 0.0,
            top: 0.0,
            right: scene.width,
            bottom: scene.height,
        },
        lines: [&["center"], &["middle"]],
    });
    found
}

/// The nearest shared line across and down, however far. The same kind of line only: a left edge
/// with a left edge, a center with a center.
pub fn nearest<'a>(
    layer: &Layer,
    edges: RectEdges,
    targets: &'a [Target],
) -> [Option<Line<'a>>; 2] {
    let own = lines_of(layer);
    [0, 1].map(|axis| {
        let mut best: Option<Line<'a>> = None;
        for target in targets {
            for align in own[axis].iter().filter(|a| target.lines[axis].contains(a)) {
                let Ok((dx, dy)) = alignment_distance(edges, target.edges, align) else {
                    continue;
                };
                let by = if axis == 0 { dx } else { dy };
                if best.is_none_or(|b| by.abs() < b.by.abs()) {
                    best = Some(Line { align, by, target });
                }
            }
        }
        best
    })
}

/// "logo's left edge", "the center of the frame".
pub fn line_words(line: &Line<'_>) -> String {
    let part = match line.align {
        "center" | "middle" => "center".to_string(),
        side => format!("{side} edge"),
    };
    match line.target.id {
        Some(_) => format!("{}'s {part}", line.target.name),
        None => format!("the {part} of the frame"),
    }
}

/// What decides where a layer sits.
fn place_key(layer: &Layer) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}|{}|{}|{}|{:?}|{:?}",
        layer.x,
        layer.y,
        layer.width,
        layer.height,
        layer.scale_x,
        layer.scale_y,
        layer.rotation,
        layer.text,
        layer.font_size,
        layer.text_align,
        layer.parent_id
    )
}

/// The receipt's lines for the layers `named` that this edit placed a few pixels off a line of
/// another layer, with the call that lines them up.
pub fn near_misses(
    before: &Document,
    after: &Document,
    named: &[String],
    fonts: impl FnOnce() -> FontRegistry,
) -> Vec<String> {
    let known = |id: &str| {
        (before.scenes.iter().flat_map(|s| &s.layers))
            .find(|l| l.id == id)
            .map(place_key)
    };
    let moved: Vec<(&Scene, &Layer)> = after
        .scenes
        .iter()
        .flat_map(|scene| scene.layers.iter().map(move |layer| (scene, layer)))
        .filter(|(scene, layer)| {
            named.contains(&layer.id)
                && scene.layers.len() > 1
                && is_plain(layer)
                // A drawing sits where it was drawn.
                && layer.layer_type != LayerType::Path
                && known(&layer.id) != Some(place_key(layer))
        })
        .take(8)
        .collect();
    if moved.is_empty() {
        return Vec::new();
    }
    let fonts = fonts();
    let mut notes = Vec::new();
    for (scene, layer) in moved {
        if notes.len() == MOST {
            break;
        }
        let scale = kino_blocks::frame_scale(scene.width, scene.height);
        let edges = layer_world_box(layer, &scene.layers, &after.scenes, Some(&fonts));
        let (w, h) = (edges.right - edges.left, edges.bottom - edges.top);
        if w >= scene.width * BACKGROUND && h >= scene.height * BACKGROUND {
            continue;
        }
        let around = targets(
            scene,
            &scene.layers,
            &after.scenes,
            Some(&fonts),
            &layer.id,
            &[],
        );
        let off: Vec<String> = nearest(layer, edges, &around)
            .into_iter()
            .flatten()
            .filter(|line| (ON_LINE * scale..=NEAR * scale).contains(&line.by.abs()))
            .map(|line| format!("{:.0} px off {}", line.by.abs(), line_words(&line)))
            .collect();
        if !off.is_empty() {
            let call: Value =
                json!({ "op": "snap", "layers": [layer.name], "reach": (NEAR * scale).ceil() });
            notes.push(format!(
                "{} sits {}: {call} lines it up, or leave it if you mean it",
                layer.name,
                off.join(" and ")
            ));
        }
    }
    notes
}
