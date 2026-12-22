//! `stand`: which layer another one stands on.

use kino_geom::paint::parse_css_color;
use kino_schema::{Layer, LayerType, Scene, StandSpec};
use serde_json::{Map, Value};

use crate::OpsError;

/// Completes a `stand` in the properties of an edit: a bare layer becomes `{on}`, a part of one is
/// laid over what the layer has, and `on` becomes the id of a layer beside it.
pub(crate) fn settle_stand(
    scene: &Scene,
    before: Option<&Layer>,
    props: &mut Map<String, Value>,
    op_name: &str,
) -> Result<(), OpsError> {
    let refuse = |why: String| Err(OpsError::Operation(format!("{op_name} stand {why}")));
    let Some(given) = props.get("stand").filter(|v| !v.is_null()) else {
        return Ok(());
    };
    if before.is_some_and(|l| matches!(l.layer_type, LayerType::Audio | LayerType::Camera)) {
        return refuse("can only be set on drawn layers.".to_string());
    }
    let mut whole = match before.and_then(|l| l.stand.as_ref()) {
        Some(had) => serde_json::to_value(had).unwrap_or_default(),
        None => Value::Object(Map::new()),
    };
    match (given, whole.as_object_mut()) {
        (Value::String(on), Some(all)) => {
            all.insert("on".to_string(), Value::String(on.clone()));
        }
        (Value::Object(part), Some(all)) => all.extend(part.clone()),
        _ => return refuse("must name a layer or be {on, shadow?, ...}.".to_string()),
    }
    let Some(on) = whole.get("on").and_then(Value::as_str) else {
        return refuse("needs `on`: the layer it stands on.".to_string());
    };
    let named: Vec<&Layer> = match scene.layers.iter().find(|l| l.id == on) {
        Some(layer) => vec![layer],
        None => scene.layers.iter().filter(|l| l.name == on).collect(),
    };
    let ground = match named[..] {
        [one] => one,
        [] => return refuse(format!("`on`: no layer \"{on}\" in this scene.")),
        _ => return refuse(format!("`on`: more than one layer is named \"{on}\".")),
    };
    let parent = match props.get("parentId") {
        Some(id) => id.as_str(),
        None => before.and_then(|l| l.parent_id.as_deref()),
    };
    if before.is_some_and(|l| l.id == ground.id) {
        return refuse("`on` must be another layer.".to_string());
    }
    if ground.parent_id.as_deref() != parent {
        return refuse(format!(
            "`on` must be a layer beside it: \"{}\" is in another group.",
            ground.name
        ));
    }
    whole["on"] = Value::String(ground.id.clone());
    let spec: StandSpec = match serde_json::from_value(whole.clone()) {
        Ok(spec) => spec,
        Err(why) => return refuse(format!("has an invalid shape: {why}.")),
    };
    spec.validate()
        .map_err(|why| OpsError::Operation(format!("{op_name} {why}.")))?;
    if parse_css_color(&spec.color).is_none() {
        return refuse(format!("color \"{}\" is not a color.", spec.color));
    }
    props.insert("stand".to_string(), whole);
    Ok(())
}
