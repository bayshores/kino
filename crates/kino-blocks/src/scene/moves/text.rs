//! How a text layer's words lie, for the moves that work on lines, words or letters.
use crate::BlocksError;
use crate::scene::values::{Object, create_layer, object};
use kino_ops::helpers::{resize_text_layer_schema, schema_to_text_input};
use kino_schema::{Layer, LayerType};
use kino_text::{FontRegistry, ShapedText, layout_text};
use serde_json::Value;

/// A layer as the animation and text engines read it.
pub fn typed_layer(layer: &Object) -> Result<Layer, BlocksError> {
    serde_json::from_value(Value::Object(layer.clone())).map_err(|problem| {
        let id = layer.get("id").and_then(Value::as_str).unwrap_or_default();
        BlocksError::InvalidInput(format!("layer {id}: {problem}"))
    })
}

/// A typed layer with every field written out, as the scene holds it.
pub fn plain_layer(layer: &Layer) -> Object {
    object(serde_json::to_value(layer).unwrap_or_default())
}

/// The lines, words and letters of a text layer.
pub fn lay_out(layer: &Layer, fonts: &FontRegistry) -> Result<ShapedText, BlocksError> {
    layout_text(&schema_to_text_input(layer), fonts)
        .map_err(|error| BlocksError::Recipe(error.to_string()))
}

/// The same for a layer the move is making.
pub fn lay_out_made(layer: &Object, fonts: &FontRegistry) -> Result<ShapedText, BlocksError> {
    lay_out(&typed_layer(layer)?, fonts)
}

/// A text layer sized to its words (a text of fixed size stays as it is).
pub fn resized(layer: &Layer, fonts: &FontRegistry) -> Layer {
    resize_text_layer_schema(layer, Some(fonts))
}

/// A new text layer, sized to its words.
pub fn sized_text(fields: Value, fonts: &FontRegistry) -> Result<Object, BlocksError> {
    let layer = typed_layer(&create_layer(LayerType::Text, fields))?;
    Ok(plain_layer(&resized(&layer, fonts)))
}
