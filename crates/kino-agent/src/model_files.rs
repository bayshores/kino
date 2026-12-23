//! 3D model (`.glb`; `.stl` and `.obj` are in mesh_files.rs) and Rive (`.riv`) asset validation and player setup for script layers:
//! checks run on import before keeping an asset, and
//! the ready script layer that plays an imported .riv with kino's own Rive player.
//!
//! A script layer's model and rive inputs hand these bytes to the script host (script_frames.rs),
//! which has no network: a model that needs another file or a decoder kino does not ship, or a
//! .riv in a format the bundled player cannot read, is refused here with the cause and the fix.
//! Only the headers (and a model's JSON chunk) are read; the geometry itself is not checked.

use serde_json::{Value, json};

/// The largest model or Rive file kino imports: 64 MB.
pub const MAX_MODEL_BYTES: usize = 64 * 1024 * 1024;
pub const MODEL_MIME: &str = "model/gltf-binary";
pub const RIVE_MIME: &str = "application/x-rive";
/// The format the bundled player reads (the `@rive-app/canvas-advanced-single` package's).
pub const RIVE_MAJOR_VERSION: u64 = 7;

const FIX: &str = "export the model again as one self-contained .glb (textures embedded, no Draco or meshopt compression, no KTX2 textures)";

/// Extensions that need a decoder the 3D library loads from elsewhere (none is shipped).
const NEEDS_DECODER: [(&str, &str); 4] = [
    ("KHR_draco_mesh_compression", "Draco mesh compression"),
    ("EXT_meshopt_compression", "meshopt compression"),
    ("KHR_meshopt_compression", "meshopt compression"),
    ("KHR_texture_basisu", "KTX2 (Basis) textures"),
];

fn whole_megabytes(bytes: usize) -> u64 {
    (bytes as f64 / 1024.0 / 1024.0).ceil() as u64
}

fn u32_at(data: &[u8], at: usize) -> u64 {
    let mut word = [0u8; 4];
    word.copy_from_slice(&data[at..at + 4]);
    u64::from(u32::from_le_bytes(word))
}

/// The first buffer or image that names a file outside this one, cut to 80 characters.
fn outside_file(json: &Value) -> Option<String> {
    ["buffers", "images"]
        .iter()
        .filter_map(|key| json.get(key).and_then(Value::as_array))
        .flatten()
        .filter_map(|entry| entry.get("uri").and_then(Value::as_str))
        .find(|uri| !uri.starts_with("data:"))
        .map(|uri| uri.chars().take(80).collect())
}

/// The refusal of a model over [`MAX_MODEL_BYTES`].
pub(crate) fn model_too_large(bytes: usize) -> String {
    format!(
        "This model is {} MB; a model may be at most 64 MB. Simplify it or shrink its textures.",
        whole_megabytes(bytes)
    )
}

/// The triangles a .glb's meshes hold, from the counts its JSON gives (each mesh once).
fn triangles_of(json: &Value) -> u64 {
    let list = |value: &Value, key: &str| {
        let all = value.get(key).and_then(Value::as_array);
        all.cloned().unwrap_or_default()
    };
    let accessors = list(json, "accessors");
    let corners = |accessor: Option<&Value>| {
        let at = accessor.and_then(Value::as_u64)? as usize;
        accessors.get(at)?.get("count").and_then(Value::as_u64)
    };
    let meshes = list(json, "meshes");
    let parts = meshes.iter().flat_map(|mesh| list(mesh, "primitives"));
    let counts = parts.map(|part| {
        let named = part.get("indices");
        let corners = corners(named.or_else(|| part.pointer("/attributes/POSITION")));
        let corners = corners.unwrap_or(0);
        match part.get("mode").and_then(Value::as_u64).unwrap_or(4) {
            4 => corners / 3,
            // A strip or a fan.
            5 | 6 => corners.saturating_sub(2),
            _ => 0,
        }
    });
    counts.fold(0, u64::saturating_add)
}

/// A .glb's facts `{triangles, meshes, nodes, materials, images, animations}`, or one sentence
/// saying why kino can't use it.
pub fn check_glb_model(data: &[u8]) -> Result<Value, String> {
    if data.len() > MAX_MODEL_BYTES {
        return Err(model_too_large(data.len()));
    }
    if data.len() < 20 || &data[..4] != b"glTF" {
        return Err(format!(
            "This file is not a binary glTF model (.glb); {FIX}."
        ));
    }
    let version = u32_at(data, 4);
    if version != 2 {
        return Err(format!(
            "This .glb is glTF version {version}; kino reads glTF 2.0, so {FIX}."
        ));
    }
    if u32_at(data, 8) > data.len() as u64 {
        return Err(
            "This .glb is cut short: its header names more bytes than the file has.".into(),
        );
    }
    let json_length = u32_at(data, 12);
    if &data[16..20] != b"JSON" || 20 + json_length > data.len() as u64 {
        return Err("This .glb has no readable JSON chunk; export it again.".into());
    }
    let text = String::from_utf8_lossy(&data[20..20 + json_length as usize]);
    let json: Value = serde_json::from_str(&text)
        .map_err(|_| "This .glb's JSON chunk can't be read; export it again.".to_string())?;
    let required = json.get("extensionsRequired").and_then(Value::as_array);
    let decoder = required.into_iter().flatten().find_map(|name| {
        let name = name.as_str()?;
        NEEDS_DECODER
            .iter()
            .find(|(extension, _)| *extension == name)
    });
    if let Some((extension, what)) = decoder {
        return Err(format!(
            "This model uses {what} ({extension}), which needs a decoder kino does not ship; {FIX}."
        ));
    }
    if let Some(file) = outside_file(&json) {
        return Err(format!(
            "This model points to another file ({file}), which a script layer can't load; {FIX}."
        ));
    }
    let count = |key: &str| json.get(key).and_then(Value::as_array).map_or(0, Vec::len);
    Ok(json!({
        "triangles": triangles_of(&json),
        "meshes": count("meshes"),
        "nodes": count("nodes"),
        "materials": count("materials"),
        "images": count("images"),
        "animations": count("animations"),
    }))
}

/// The sentence for a .gltf file: kino imports models only as one .glb file.
pub fn gltf_refusal(text: &str) -> String {
    let json: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let cause = match outside_file(&json) {
        Some(file) => {
            format!("this .gltf points to other files ({file}), which a script layer can't load")
        }
        None => "kino imports 3D models as one .glb file".to_string(),
    };
    let mut letters = cause.chars();
    let first = letters.next().map(|c| c.to_ascii_uppercase());
    format!("{}{}; {FIX}.", first.unwrap_or_default(), letters.as_str())
}

/// A variable-length unsigned number (7 bits a byte, low bits first), as the header writes them.
fn read_var_uint(data: &[u8], offset: usize) -> Option<(u64, usize)> {
    let (mut value, mut shift, mut at) = (0u64, 0u32, offset);
    while at < data.len() && shift < 35 {
        let byte = data[at];
        at += 1;
        value += u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Some((value, at));
        }
        shift += 7;
    }
    None
}

/// A .riv's format version ("7.1"), or one sentence saying why kino can't use it.
pub fn check_rive_file(data: &[u8]) -> Result<String, String> {
    if data.len() > MAX_MODEL_BYTES {
        return Err(format!(
            "This Rive file is {} MB; a .riv may be at most 64 MB. Shrink its pictures in Rive and export it again.",
            whole_megabytes(data.len())
        ));
    }
    if data.len() < 8 || &data[..4] != b"RIVE" {
        return Err("This file is not a Rive file (.riv): it does not start with RIVE. Export it from the Rive editor as a .riv file.".into());
    }
    let major = read_var_uint(data, 4);
    let minor = major.and_then(|(_, next)| read_var_uint(data, next));
    let (Some((major, _)), Some((minor, _))) = (major, minor) else {
        return Err(
            "This .riv is cut short: its header ends early. Export it from Rive again.".into(),
        );
    };
    if major != RIVE_MAJOR_VERSION {
        return Err(format!(
            "This .riv uses Rive format {major}; kino's player reads format {RIVE_MAJOR_VERSION}. Export it again from a current Rive editor."
        ));
    }
    Ok(format!("{major}.{minor}"))
}

/// The script layer module that plays a .riv (the original's RIVE_PLAYER_SCRIPT, word for word).
/// A timeline animation seeks straight to the frame's time. A state machine runs from its start in
/// steps of 1/120 s (forward from the last frame, from the start again after a step back), so the
/// same time always gives the same picture. A name that is not in the file fails with the names
/// it has; a picture or font the file would download fails with the fix.
pub const RIVE_PLAYER_SCRIPT: &str = r#"import RiveCanvas from "@rive-app/canvas-advanced-single";

const STEP = 1 / 120;

export default async function setup(layer) {
  if (!layer.models.file) throw new Error("the file input is empty: give values.file a .riv src (/api/media/<id>.riv)");
  const rive = await RiveCanvas();
  const outside = [];
  const loader = new rive.CustomFileAssetLoader({ loadContents(asset, bytes) {
    if (!bytes || !bytes.length) outside.push(asset.name);
    return false;
  } });
  const file = await rive.load(new Uint8Array(layer.models.file), loader, false);
  if (outside.length) throw new Error("this .riv loads " + outside.join(", ") + " from outside the file; in Rive, export it again with its pictures and fonts embedded");
  const renderer = rive.makeRenderer(layer.canvas);
  const fits = { contain: rive.Fit.contain, cover: rive.Fit.cover, fill: rive.Fit.fill };
  const names = (count, at) => Array.from({ length: count }, (_, index) => at(index).name);
  const quoted = (list) => list.length ? list.map((name) => JSON.stringify(name)).join(", ") : "none";
  let shown = null;

  function release() {
    if (!shown) return;
    shown.player?.delete();
    shown.artboard.delete();
    shown = null;
  }

  function pick(artboardName, animationName) {
    release();
    let artboard = null;
    try { artboard = artboardName ? file.artboardByName(artboardName) : file.defaultArtboard(); } catch { artboard = null; }
    if (!artboard) {
      const all = [];
      for (let index = 0; index < file.artboardCount(); index += 1) {
        const other = file.artboardByIndex(index);
        all.push(other.name);
        other.delete();
      }
      throw new Error("this .riv has no artboard " + JSON.stringify(artboardName) + "; its artboards: " + quoted(all));
    }
    const animations = names(artboard.animationCount(), (index) => artboard.animationByIndex(index));
    const machines = names(artboard.stateMachineCount(), (index) => artboard.stateMachineByIndex(index));
    let player = null, machine = false;
    if (animationName ? animations.includes(animationName) : animations.length) {
      player = new rive.LinearAnimationInstance(artboard.animationByName(animationName || animations[0]), artboard);
    } else if (animationName ? machines.includes(animationName) : machines.length) {
      player = new rive.StateMachineInstance(artboard.stateMachineByName(animationName || machines[0]), artboard);
      machine = true;
    } else if (animationName) {
      const named = artboard.name;
      artboard.delete();
      throw new Error("artboard " + JSON.stringify(named) + " has no animation or state machine " + JSON.stringify(animationName) + "; its animations: " + quoted(animations) + "; its state machines: " + quoted(machines));
    }
    shown = { key: artboardName + "\n" + animationName, artboard, player, machine, start: player && !machine ? player.time : 0, steps: 0 };
    if (machine) player.advance(0);
    artboard.advance(0);
  }

  function seek(time) {
    const { artboard, player } = shown;
    if (!player) return;
    if (!shown.machine) {
      player.time = shown.start;
      player.advance(time);
      player.apply(1);
      artboard.advance(0);
      return;
    }
    const steps = Math.round(time / STEP);
    if (steps < shown.steps) pick(...shown.key.split("\n"));
    while (shown.steps < steps) {
      shown.player.advance(STEP);
      shown.artboard.advance(STEP);
      shown.steps += 1;
    }
  }

  return function draw(frame) {
    const values = frame.values;
    const key = values.artboard + "\n" + values.animation;
    if (!shown || shown.key !== key) pick(values.artboard, values.animation);
    seek(Math.max(0, frame.time * values.speed));
    renderer.clear();
    renderer.save();
    // In layer pixels: kino has already scaled the canvas by the pixel ratio for this draw.
    renderer.align(fits[values.fit] ?? rive.Fit.contain, rive.Alignment.center,
      { minX: 0, minY: 0, maxX: layer.width, maxY: layer.height }, shown.artboard.bounds);
    shown.artboard.draw(renderer);
    renderer.restore();
    renderer.flush();
    rive.resolveAnimationFrame();
  };
}
"#;

/// A whole number as an integer (1920, not 1920.0), as the original writes sizes.
fn plain(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        json!(n as i64)
    } else {
        json!(n)
    }
}

/// An add_layer op for a script layer that plays the imported .riv at `src` (/api/media/<id>.riv):
/// the default artboard's first animation at normal speed, contained in the layer, `width` by
/// `height` from the top-left corner (the video's size; 1920 by 1080 without one).
pub fn rive_layer_op(src: &str, frame: Option<(f64, f64)>) -> Value {
    let (width, height) = frame.unwrap_or((1920.0, 1080.0));
    json!({
        "op": "add_layer",
        "layerType": "script",
        "name": "rive",
        "properties": {
            "x": 0,
            "y": 0,
            "width": plain(width),
            "height": plain(height),
            "script": RIVE_PLAYER_SCRIPT,
            "inputs": [
                { "key": "file", "type": "rive", "label": "Rive file" },
                { "key": "artboard", "type": "text", "label": "Artboard (empty: the file's default)" },
                { "key": "animation", "type": "text", "label": "Animation or state machine (empty: the first)" },
                { "key": "speed", "type": "number", "min": 0, "max": 4, "step": 0.05, "label": "Speed" },
                { "key": "fit", "type": "select", "options": ["contain", "cover", "fill"], "label": "Fit" },
            ],
            "values": { "file": src, "artboard": "", "animation": "", "speed": 1, "fit": "contain" },
        },
    })
}

/// The call that plays an imported .riv (an import's `next:`): `edit {"ops":[<rive_layer_op>]}`.
pub fn rive_edit(src: &str, frame: Option<(f64, f64)>) -> String {
    let ops = json!({ "ops": [rive_layer_op(src, frame)] });
    format!("edit {ops}")
}

/// The guide that shows a program with a model in it.
pub(crate) const MODEL_GUIDE: &str = r#"library {"topic":"guide","name":"models"}"#;

/// What an imported model is for, after "imported <name> as <src>".
pub(crate) fn model_use(src: &str, model: &Value) -> String {
    let facts = crate::mesh_files::facts_text(model);
    let facts = match facts.is_empty() {
        true => String::new(),
        false => format!(" ({facts})"),
    };
    let layer = match src.ends_with(".glb") {
        true => "Or give it to a script layer's model input (script-3d reference).",
        false => "A script layer's 3D library reads only .glb, not this file.",
    };
    let colors = match model.get("materials").and_then(Value::as_str) {
        Some(name) => {
            format!(" Its colors are in another file ({name}), which kino does not read.")
        }
        None => String::new(),
    };
    format!(
        ", a 3D model{facts}. Put it into a GPU program: write \"//! model thing\" in the code and \
         give models:{{thing:\"{src}\"}} (any name). {layer}{colors}"
    )
}

/// Builds a minimal red unit-cube `.glb` fixture in memory for tests.
/// `extensions_required` and `external_uri` construct variants that import must refuse.
#[cfg(test)]
pub(crate) fn cube_glb(extensions_required: Option<&str>, external_uri: Option<&str>) -> Vec<u8> {
    // Each face: its normal and two directions across it; 4 corners a face.
    let faces: [[[f32; 3]; 3]; 6] = [
        [[1., 0., 0.], [0., 0., -1.], [0., 1., 0.]],
        [[-1., 0., 0.], [0., 0., 1.], [0., 1., 0.]],
        [[0., 1., 0.], [1., 0., 0.], [0., 0., -1.]],
        [[0., -1., 0.], [1., 0., 0.], [0., 0., 1.]],
        [[0., 0., 1.], [1., 0., 0.], [0., 1., 0.]],
        [[0., 0., -1.], [-1., 0., 0.], [0., 1., 0.]],
    ];
    let (mut positions, mut normals, mut indices) = (Vec::new(), Vec::new(), Vec::new());
    for (face, [normal, right, up]) in faces.iter().enumerate() {
        for (u, v) in [(0., 0.), (1., 0.), (1., 1.), (0., 1.)] {
            for axis in 0..3 {
                let at = normal[axis] * 0.5 + right[axis] * (u - 0.5) + up[axis] * (v - 0.5);
                positions.extend_from_slice(&f32::to_le_bytes(at));
                normals.extend_from_slice(&f32::to_le_bytes(normal[axis]));
            }
        }
        let base = face as u16 * 4;
        for corner in [0, 1, 2, 0, 2, 3] {
            indices.extend_from_slice(&u16::to_le_bytes(base + corner));
        }
    }
    let (position_end, normal_end) = (positions.len(), positions.len() + normals.len());
    let mut binary = [positions, normals, indices].concat();
    binary.resize(binary.len().next_multiple_of(4), 0);
    let mut buffer = json!({ "byteLength": binary.len() });
    if let Some(uri) = external_uri {
        buffer["uri"] = json!(uri);
    }
    let mut gltf = json!({
        "asset": { "version": "2.0", "generator": "kino test" },
        "scene": 0, "scenes": [{ "nodes": [0] }], "nodes": [{ "mesh": 0 }],
        "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0, "NORMAL": 1 }, "indices": 2, "material": 0 }] }],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 24, "type": "VEC3", "min": [-0.5, -0.5, -0.5], "max": [0.5, 0.5, 0.5] },
            { "bufferView": 1, "componentType": 5126, "count": 24, "type": "VEC3" },
            { "bufferView": 2, "componentType": 5123, "count": 36, "type": "SCALAR" },
        ],
        "bufferViews": [
            { "buffer": 0, "byteOffset": 0, "byteLength": position_end, "target": 34962 },
            { "buffer": 0, "byteOffset": position_end, "byteLength": normal_end - position_end, "target": 34962 },
            { "buffer": 0, "byteOffset": normal_end, "byteLength": 72, "target": 34963 },
        ],
        "buffers": [buffer],
        "materials": [{ "pbrMetallicRoughness": { "baseColorFactor": [1, 0, 0, 1], "metallicFactor": 0, "roughnessFactor": 1 } }],
    });
    if let Some(extension) = extensions_required {
        gltf["extensionsRequired"] = json!([extension]);
        gltf["extensionsUsed"] = json!([extension]);
    }
    let mut text = gltf.to_string().into_bytes();
    text.resize(text.len().next_multiple_of(4), b' ');
    let chunk =
        |kind: &[u8; 4], data: &[u8]| [&(data.len() as u32).to_le_bytes()[..], kind, data].concat();
    let mut body = chunk(b"JSON", &text);
    if external_uri.is_none() {
        body.extend(chunk(b"BIN\0", &binary));
    }
    let length = (12 + body.len()) as u32;
    [
        &b"glTF"[..],
        &2u32.to_le_bytes(),
        &length.to_le_bytes(),
        &body,
    ]
    .concat()
}

#[cfg(test)]
mod call_tests;
