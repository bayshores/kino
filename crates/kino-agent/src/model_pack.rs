//! Packs a glTF model that comes as several files (`.gltf`, `.bin`, pictures) into one `.glb`:
//! the numbers and the pictures go one after another into the .glb's single binary part.

use std::collections::HashMap;

use serde_json::{Value, json};

/// `files` holds each other file's bytes under the path the `.gltf` names it by.
pub(crate) fn pack_glb(gltf: &[u8], files: &HashMap<String, Vec<u8>>) -> Result<Vec<u8>, String> {
    let mut model: Value =
        serde_json::from_slice(gltf).map_err(|_| "its .gltf is not readable JSON".to_string())?;
    let mut binary: Vec<u8> = Vec::new();
    // Every part starts on a multiple of 4, as a .glb needs.
    let mut add = |uri: &str| -> Result<(usize, usize), String> {
        let named = crate::commons::percent_decoded(uri);
        let bytes = files.get(uri).or_else(|| files.get(&named));
        let bytes = bytes.ok_or_else(|| format!("its file {named} is missing"))?;
        let start = binary.len();
        binary.extend_from_slice(bytes);
        binary.resize(binary.len().next_multiple_of(4), 0);
        Ok((start, bytes.len()))
    };

    let mut starts = Vec::new();
    for buffer in list(&mut model, "buffers") {
        let uri = buffer["uri"].as_str().unwrap_or_default().to_string();
        let (start, length) = add(&uri)?;
        if (length as u64) < buffer["byteLength"].as_u64().unwrap_or(0) {
            return Err(format!("its file {uri} is cut short"));
        }
        starts.push(start as u64);
    }
    let mut views = std::mem::take(list(&mut model, "bufferViews"));
    for view in &mut views {
        let buffer = view["buffer"].as_u64().unwrap_or(0) as usize;
        let start = starts
            .get(buffer)
            .ok_or("it names a part that is not there")?;
        view["byteOffset"] = json!(view["byteOffset"].as_u64().unwrap_or(0) + start);
        view["buffer"] = json!(0);
    }
    for image in list(&mut model, "images") {
        let Some(uri) = image["uri"].as_str().map(str::to_string) else {
            continue;
        };
        let (start, length) = add(&uri)?;
        let kind = match uri.to_ascii_lowercase().ends_with(".png") {
            true => "image/png",
            false => "image/jpeg",
        };
        if let Some(fields) = image.as_object_mut() {
            fields.remove("uri");
            fields.insert("mimeType".into(), json!(kind));
            fields.insert("bufferView".into(), json!(views.len()));
        }
        views.push(json!({ "buffer": 0, "byteOffset": start, "byteLength": length }));
    }
    model["bufferViews"] = json!(views);
    model["buffers"] = json!([{ "byteLength": binary.len() }]);
    // A model without pictures keeps no empty list: glTF allows none.
    if let Some(fields) = model.as_object_mut() {
        fields.retain(|_, value| value.as_array().is_none_or(|all| !all.is_empty()));
    }

    let mut text = serde_json::to_vec(&model).map_err(|e| e.to_string())?;
    text.resize(text.len().next_multiple_of(4), b' ');
    let total = 12 + 8 + text.len() + 8 + binary.len();
    let mut out = Vec::with_capacity(total);
    out.extend(b"glTF");
    for number in [2, total as u32, text.len() as u32] {
        out.extend(number.to_le_bytes());
    }
    out.extend(b"JSON");
    out.extend(text);
    out.extend((binary.len() as u32).to_le_bytes());
    out.extend(b"BIN\0");
    out.extend(binary);
    Ok(out)
}

/// The model's list called `key`, made empty when it has none.
fn list<'a>(model: &'a mut Value, key: &str) -> &'a mut Vec<Value> {
    if !model[key].is_array() {
        model[key] = json!([]);
    }
    match &mut model[key] {
        Value::Array(all) => all,
        _ => unreachable!("made a list above"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_in_several_files_becomes_one_glb_that_kino_takes() {
        let gltf = json!({
            "asset": { "version": "2.0" }, "nodes": [{ "mesh": 0 }],
            "materials": [{ "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } } }],
            "textures": [{ "source": 0 }], "images": [{ "uri": "textures/red%20tile.jpg" }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "material": 0 }] }],
            "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" }],
            "bufferViews": [{ "buffer": 0, "byteLength": 36 }],
            "buffers": [{ "uri": "tile.bin", "byteLength": 37 }]
        })
        .to_string();
        let mut files = HashMap::from([
            ("tile.bin".to_string(), vec![7u8; 37]),
            ("textures/red tile.jpg".to_string(), vec![9u8; 5]),
        ]);
        let glb = pack_glb(gltf.as_bytes(), &files).unwrap();
        let facts = crate::model_files::check_glb_model(&glb).unwrap();
        assert_eq!(
            (&facts["triangles"], &facts["images"]),
            (&json!(1), &json!(1))
        );
        let length = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
        let model: Value = serde_json::from_slice(&glb[20..20 + length]).unwrap();
        assert_eq!(
            model["images"][0],
            json!({ "mimeType": "image/jpeg", "bufferView": 1 })
        );
        // 37 bytes of numbers, then the picture on the next multiple of 4.
        assert_eq!(
            model["bufferViews"][1],
            json!({ "buffer": 0, "byteOffset": 40, "byteLength": 5 })
        );
        assert_eq!(&glb[20 + length + 8 + 40..][..5], [9; 5]);
        files.remove("tile.bin");
        let missing = pack_glb(gltf.as_bytes(), &files).unwrap_err();
        assert_eq!(missing, "its file tile.bin is missing");
    }
}
