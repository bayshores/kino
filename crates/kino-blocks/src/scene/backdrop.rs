//! A look's background, drawn under everything a composition adds: an accent rule (editorial), a
//! block along one side (bold), a glow that drifts slowly (calm) or a band (data). Every layer
//! is decor, so `check`'s rules about text, overlap and pace skip it.
use super::build::{animation, with_alpha};
use super::style::Style;
use super::values::{Fields, Object, create_layer, object, round, whole};
use crate::formats::safe_area;
use kino_schema::LayerType;
use serde_json::{Value, json};

/// The background layers for a scene `duration` seconds long. Their IDs start with `id`.
pub fn backdrop_layers(style: &Style, duration: f64, id: &str, reduced: bool) -> Vec<Object> {
    let frame = style.frame;
    let (width, height) = (frame.width, frame.height);
    let portrait = frame.portrait();
    let of = |wide: f64, tall: f64| if portrait { tall } else { wide };
    let decor = |layer_type: LayerType,
                 part: &str,
                 name: &str,
                 [x, y, w, h]: [f64; 4],
                 fill: Value| {
        create_layer(
            layer_type,
            json!({
                "role": "decor", "allowOverlap": true, "id": format!("{id}-{part}"), "name": name,
                "x": x, "y": y, "width": w, "height": h, "fill": fill,
            }),
        )
    };
    let flat = |part, name, area, color| {
        vec![decor(
            LayerType::Rectangle,
            part,
            name,
            area,
            json!(style.paint(color)),
        )]
    };
    match style.background {
        "rule" => {
            let safe = safe_area(width, height);
            let thick = whole(4.0 * style.scale).max(3.0);
            let y = whole(safe.y / 2.0 - thick / 2.0).max(8.0);
            let area = [safe.x, y, whole(width * of(0.12, 0.22)), thick];
            flat("rule", "Accent rule", area, "accent")
        }
        "block" => {
            let area = if portrait {
                let tall = whole(height * 0.3);
                [0.0, height - tall, width, tall]
            } else {
                let wide = whole(width * 0.34);
                [width - wide, 0.0, wide, height]
            };
            flat("block", "Side block", area, "surface")
        }
        "glow" => {
            let size = whole(width.max(height) * 0.75);
            let x = whole(width * of(0.42, 0.1) - size / 2.0 + width * 0.08);
            let y = whole(height * of(0.36, 0.32) - size / 2.0);
            let accent = style.paint("accent");
            let fill = json!({"type": "radial", "angle": 0.0, "stops": [
                {"offset": 0.0, "color": with_alpha(accent, 0.2)},
                {"offset": 1.0, "color": with_alpha(accent, 0.0)},
            ]});
            let mut glow = decor(LayerType::Ellipse, "glow", "Glow", [x, y, size, size], fill);
            glow.put("perpetual", true);
            if !reduced && duration > 0.0 {
                let mut drift = object(json!({"id": format!("{id}-glow.drift")}));
                drift.extend(animation(
                    "Drift",
                    "custom",
                    0.0,
                    round(duration),
                    json!("smooth"),
                    json!({"x": x}),
                    json!({"x": x + whole(width * 0.06)}),
                ));
                glow.put("animations", vec![Value::Object(drift)]);
            }
            vec![glow]
        }
        "band" => {
            let area = [
                0.0,
                whole(height * 0.7),
                width,
                whole(height * of(0.22, 0.16)),
            ];
            flat("band", "Band", area, "surface")
        }
        _ => Vec::new(),
    }
}
