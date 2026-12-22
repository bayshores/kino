//! `.glb` (glTF 2.0 in one file): every mesh of its scene where its nodes put it, in its rest pose,
//! with the base color of its materials.

use serde_json::Value;

use super::{Mesh, Paint};

const AGAIN: &str =
    "export it again as one plain .glb (textures inside, no Draco or meshopt compression)";

/// Rows of an affine 3x4 matrix.
type Place = [[f32; 4]; 3];

const HERE: Place = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
];

fn then(a: &Place, b: &Place) -> Place {
    std::array::from_fn(|r| {
        std::array::from_fn(|c| {
            let sum: f32 = (0..3).map(|k| a[r][k] * b[k][c]).sum();
            sum + if c == 3 { a[r][3] } else { 0.0 }
        })
    })
}

fn moved(m: &Place, p: [f32; 3]) -> [f32; 3] {
    m.map(|row| row[0] * p[0] + row[1] * p[1] + row[2] * p[2] + row[3])
}

fn turned_over(m: &Place) -> bool {
    let [a, b, c] = m;
    let det = a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
        + a[2] * (b[0] * c[1] - b[1] * c[0]);
    det < 0.0
}

fn floats<const N: usize>(value: &Value) -> Option<[f32; N]> {
    let list = value.as_array().filter(|list| list.len() >= N)?;
    let mut out = [0.0; N];
    for (to, from) in out.iter_mut().zip(list) {
        *to = from.as_f64()? as f32;
    }
    Some(out)
}

/// A matrix written one column after the other.
fn columns(m: &[f32]) -> Place {
    std::array::from_fn(|r| std::array::from_fn(|c| m[c * 4 + r]))
}

fn place_of(node: &Value) -> Place {
    if let Some(m) = floats::<16>(&node["matrix"]) {
        return columns(&m);
    }
    let [x, y, z, w] = floats(&node["rotation"]).unwrap_or([0.0, 0.0, 0.0, 1.0]);
    let s: [f32; 3] = floats(&node["scale"]).unwrap_or([1.0; 3]);
    let t: [f32; 3] = floats(&node["translation"]).unwrap_or([0.0; 3]);
    let turn = [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - z * w),
            2.0 * (x * z + y * w),
        ],
        [
            2.0 * (x * y + z * w),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - x * w),
        ],
        [
            2.0 * (x * z - y * w),
            2.0 * (y * z + x * w),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ];
    std::array::from_fn(|r| {
        [
            turn[r][0] * s[0],
            turn[r][1] * s[1],
            turn[r][2] * s[2],
            t[r],
        ]
    })
}

fn index(value: &Value) -> Option<usize> {
    value.as_u64().map(|n| n as usize)
}

/// The bytes after "base64," of a data address.
fn from_base64(uri: &str) -> Option<Vec<u8>> {
    let (_, text) = uri.strip_prefix("data:")?.split_once("base64,")?;
    let (mut out, mut held, mut bits) = (Vec::with_capacity(text.len() * 3 / 4), 0_u32, 0);
    for c in text.bytes().take_while(|c| *c != b'=') {
        let six = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        held = held << 6 | u32::from(six);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((held >> bits) as u8);
        }
    }
    Some(out)
}

struct File<'a> {
    json: Value,
    buffers: Vec<std::borrow::Cow<'a, [u8]>>,
}

impl File<'_> {
    fn view(&self, at: usize) -> Option<(&[u8], usize)> {
        let view = &self.json["bufferViews"][at];
        let from = index(&view["byteOffset"]).unwrap_or(0);
        let buffer = self.buffers.get(index(&view["buffer"])?)?;
        let bytes = buffer.get(from..from.checked_add(index(&view["byteLength"])?)?)?;
        Some((bytes, index(&view["byteStride"]).unwrap_or(0)))
    }

    /// The numbers of an accessor, `wide` of them in a row.
    fn numbers(&self, at: usize) -> Option<(Vec<f32>, usize)> {
        let accessor = &self.json["accessors"][at];
        let wide = match accessor["type"].as_str()? {
            "SCALAR" => 1,
            "VEC2" => 2,
            "VEC3" => 3,
            "VEC4" => 4,
            "MAT4" => 16,
            _ => return None,
        };
        let kind = accessor["componentType"].as_u64()?;
        let size = match kind {
            5120 | 5121 => 1,
            5122 | 5123 => 2,
            5125 | 5126 => 4,
            _ => return None,
        };
        let whole = accessor["normalized"].as_bool() == Some(true);
        let count = index(&accessor["count"])?;
        let (bytes, stride) = self.view(index(&accessor["bufferView"])?)?;
        let bytes = bytes.get(index(&accessor["byteOffset"]).unwrap_or(0)..)?;
        let row = size * wide;
        let stride = if stride == 0 { row } else { stride };
        if count == 0 || (count - 1).checked_mul(stride)?.checked_add(row)? > bytes.len() {
            return None;
        }
        let mut out = Vec::with_capacity(count * wide);
        for i in 0..count {
            for b in bytes[i * stride..i * stride + row].chunks_exact(size) {
                let (n, most) = match kind {
                    5120 => (f32::from(b[0] as i8), 127.0),
                    5121 => (f32::from(b[0]), 255.0),
                    5122 => (f32::from(i16::from_le_bytes([b[0], b[1]])), 32767.0),
                    5123 => (f32::from(u16::from_le_bytes([b[0], b[1]])), 65535.0),
                    5125 => (u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32, 1.0),
                    _ => (f32::from_le_bytes([b[0], b[1], b[2], b[3]]), 1.0),
                };
                out.push(if whole { (n / most).max(-1.0) } else { n });
            }
        }
        Some((out, wide))
    }

    /// The numbers of the corners, which may be too large for an f32 to hold.
    fn corners(&self, at: usize) -> Option<Vec<u32>> {
        let accessor = &self.json["accessors"][at];
        if accessor["componentType"] != 5125 {
            let (numbers, _) = self.numbers(at)?;
            return Some(numbers.into_iter().map(|n| n as u32).collect());
        }
        let (bytes, _) = self.view(index(&accessor["bufferView"])?)?;
        let from = index(&accessor["byteOffset"]).unwrap_or(0);
        let long = index(&accessor["count"])?.checked_mul(4)?;
        let bytes = bytes.get(from..from.checked_add(long)?)?;
        let fours = bytes.as_chunks::<4>().0.iter();
        Some(fours.map(|b| u32::from_le_bytes(*b)).collect())
    }

    fn picture(&self, texture: usize) -> Option<Vec<u8>> {
        let texture = &self.json["textures"][texture];
        let webp = &texture["extensions"]["EXT_texture_webp"]["source"];
        let image = &self.json["images"][index(webp).or_else(|| index(&texture["source"]))?];
        match index(&image["bufferView"]) {
            Some(view) => Some(self.view(view)?.0.to_vec()),
            None => from_base64(image["uri"].as_str()?),
        }
    }
}

struct Reading<'a> {
    file: File<'a>,
    out: Mesh,
    /// Each texture's number in `out.pictures`.
    pictures: Vec<(usize, Option<usize>)>,
    colored: bool,
    pictured: bool,
}

impl Reading<'_> {
    fn paint(&mut self, material: &Value) -> (Paint, [f32; 4]) {
        let rough = &material["pbrMetallicRoughness"];
        let older = &material["extensions"]["KHR_materials_pbrSpecularGlossiness"];
        let (factor, texture) = if older.is_object() {
            (&older["diffuseFactor"], &older["diffuseTexture"])
        } else {
            (&rough["baseColorFactor"], &rough["baseColorTexture"])
        };
        let picture = index(&texture["index"]).and_then(|at| {
            if let Some((_, known)) = self.pictures.iter().find(|(t, _)| *t == at) {
                return *known;
            }
            let found = self.file.picture(at).map(|bytes| {
                self.out.pictures.push(bytes);
                self.out.pictures.len() - 1
            });
            self.pictures.push((at, found));
            found
        });
        let shift = &texture["extensions"]["KHR_texture_transform"];
        let [x, y] = floats(&shift["offset"]).unwrap_or([0.0; 2]);
        let [wide, tall] = floats(&shift["scale"]).unwrap_or([1.0; 2]);
        let paint = Paint {
            end: 0,
            color: floats(factor).unwrap_or([1.0; 3]),
            picture,
        };
        (paint, [x, y, wide, tall])
    }

    fn part(&mut self, part: &Value, at: &Place, bones: &[Place]) -> Result<(), String> {
        let mode = part["mode"].as_u64().unwrap_or(4);
        if !(4..=6).contains(&mode) {
            return Ok(()); // points and lines have no surface
        }
        let broken = || format!("this .glb names data that is not in it; {AGAIN}");
        let has = &part["attributes"];
        let read = |file: &File, name: &str| index(&has[name]).and_then(|i| file.numbers(i));
        let (places, _) = read(&self.file, "POSITION")
            .filter(|(_, wide)| *wide == 3)
            .ok_or_else(broken)?;
        let base = self.out.points.len() as u32;
        let count = places.len() / 3;
        let joints = read(&self.file, "JOINTS_0").zip(read(&self.file, "WEIGHTS_0"));
        let joints = joints.filter(|((j, _), (w, _))| {
            !bones.is_empty() && j.len() == count * 4 && w.len() == count * 4
        });
        for (i, p) in places.as_chunks::<3>().0.iter().enumerate() {
            let p = *p;
            self.out.points.push(match &joints {
                Some(((joints, _), (weights, _))) => {
                    let mut sum = [0.0; 3];
                    for k in i * 4..i * 4 + 4 {
                        let bone = bones.get(joints[k] as usize).unwrap_or(&HERE);
                        let q = moved(bone, p);
                        (0..3).for_each(|a| sum[a] += q[a] * weights[k]);
                    }
                    sum
                }
                None => moved(at, p),
            });
        }
        let (mut paint, [x, y, wide, tall]) = self.paint(
            &self.file.json["materials"][index(&part["material"]).unwrap_or(usize::MAX)].clone(),
        );
        match read(&self.file, "TEXCOORD_0")
            .filter(|(uv, wide)| *wide == 2 && uv.len() == count * 2)
        {
            Some((uvs, _)) if paint.picture.is_some() => {
                self.pictured = true;
                self.out.uvs.resize(base as usize, [0.0; 2]);
                let uvs = uvs.as_chunks::<2>().0.iter();
                (self.out.uvs).extend(uvs.map(|uv| [uv[0] * wide + x, uv[1] * tall + y]));
            }
            _ => paint.picture = None,
        }
        if let Some((colors, wide)) = read(&self.file, "COLOR_0")
            && wide >= 3
            && colors.len() == count * wide
        {
            self.colored = true;
            self.out.colors.resize(base as usize, [1.0; 3]);
            let colors = colors.chunks_exact(wide);
            self.out.colors.extend(colors.map(|c| [c[0], c[1], c[2]]));
        }
        let corners = match index(&part["indices"]) {
            Some(at) => self.file.corners(at).ok_or_else(broken)?,
            None => (0..count as u32).collect(),
        };
        if corners.iter().any(|c| *c as usize >= count) {
            return Err(broken());
        }
        let over = joints.is_none() && turned_over(at);
        let mut add = |[a, b, c]: [u32; 3]| {
            let [b, c] = if over { [c, b] } else { [b, c] };
            self.out.triangles.push([a + base, b + base, c + base]);
        };
        match mode {
            4 => corners.as_chunks::<3>().0.iter().for_each(|t| add(*t)),
            5 => (corners.windows(3).enumerate()).for_each(|(i, t)| match i % 2 {
                0 => add([t[0], t[1], t[2]]),
                _ => add([t[1], t[0], t[2]]),
            }),
            _ => (corners.get(1..).unwrap_or_default().windows(2))
                .for_each(|t| add([corners[0], t[0], t[1]])),
        }
        paint.end = self.out.triangles.len();
        self.out.paints.push(paint);
        Ok(())
    }
}

pub(super) fn read(bytes: &[u8]) -> Result<Mesh, String> {
    if bytes.len() < 20 || &bytes[..4] != b"glTF" {
        return Err(format!("this is not a .glb file; {AGAIN}"));
    }
    let mut rest = &bytes[12..];
    let (mut json, mut binary) = (None, None);
    while let Some((head, tail)) = rest.split_at_checked(8) {
        let long = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let chunk = tail.get(..long).ok_or("this .glb is cut short")?;
        match &head[4..] {
            b"JSON" => json = json.or(Some(chunk)),
            b"BIN\0" => binary = binary.or(Some(chunk)),
            _ => {}
        }
        rest = &tail[long..];
    }
    let json: Value = json
        .and_then(|text| serde_json::from_slice(text).ok())
        .ok_or_else(|| format!("this .glb cannot be read; {AGAIN}"))?;
    for packed in json["extensionsRequired"].as_array().into_iter().flatten() {
        let packed = packed.as_str().unwrap_or_default();
        if packed.contains("draco") || packed.contains("meshopt") || packed.contains("basisu") {
            return Err(format!("this .glb is packed with {packed}; {AGAIN}"));
        }
    }
    let mut buffers = Vec::new();
    for buffer in json["buffers"].as_array().into_iter().flatten() {
        let bytes = match buffer["uri"].as_str() {
            Some(uri) => from_base64(uri).map(Into::into),
            None => binary.map(Into::into),
        };
        buffers.push(bytes.ok_or_else(|| format!("this .glb keeps its data elsewhere; {AGAIN}"))?);
    }
    let nodes: Vec<Value> = json["nodes"].as_array().cloned().unwrap_or_default();
    let meshes = json["meshes"].as_array().cloned().unwrap_or_default();
    let scene = &json["scenes"][index(&json["scene"]).unwrap_or(0)]["nodes"];
    let kids = |node: &Value| -> Vec<usize> {
        let list = node["children"].as_array().into_iter().flatten();
        list.filter_map(index).collect()
    };
    let mut roots: Vec<usize> = (scene.as_array().into_iter().flatten())
        .filter_map(index)
        .collect();
    if roots.is_empty() {
        let held: Vec<usize> = nodes.iter().flat_map(kids).collect();
        roots = (0..nodes.len()).filter(|n| !held.contains(n)).collect();
    }
    // Where every node stands; a node that is reached twice keeps its first place.
    let mut stands: Vec<Option<Place>> = vec![None; nodes.len()];
    let mut order = Vec::new();
    let mut open: Vec<(usize, Place)> = roots.into_iter().map(|n| (n, HERE)).collect();
    while let Some((n, above)) = open.pop() {
        if n >= nodes.len() || stands[n].is_some() {
            continue;
        }
        let here = then(&above, &place_of(&nodes[n]));
        stands[n] = Some(here);
        order.push(n);
        open.extend(kids(&nodes[n]).into_iter().map(|kid| (kid, here)));
    }
    let mut reading = Reading {
        file: File { json, buffers },
        out: Mesh::default(),
        pictures: Vec::new(),
        colored: false,
        pictured: false,
    };
    for n in order {
        let Some(mesh) = index(&nodes[n]["mesh"]).and_then(|m| meshes.get(m)) else {
            continue;
        };
        let bones = index(&nodes[n]["skin"]).map_or(Vec::new(), |skin| {
            let skin = &reading.file.json["skins"][skin];
            let unbound = index(&skin["inverseBindMatrices"]).and_then(|a| reading.file.numbers(a));
            let joints = skin["joints"].as_array().into_iter().flatten();
            joints
                .enumerate()
                .map(|(i, joint)| {
                    let stands = index(joint).and_then(|j| *stands.get(j)?).unwrap_or(HERE);
                    let unbind = unbound
                        .as_ref()
                        .and_then(|(m, _)| m.get(i * 16..i * 16 + 16));
                    unbind.map_or(stands, |m| then(&stands, &columns(m)))
                })
                .collect()
        });
        for part in mesh["primitives"].as_array().into_iter().flatten() {
            reading.part(part, &stands[n].unwrap_or(HERE), &bones)?;
        }
    }
    let mut out = reading.out;
    if reading.colored {
        out.colors.resize(out.points.len(), [1.0; 3]);
    }
    if reading.pictured {
        out.uvs.resize(out.points.len(), [0.0; 2]);
    }
    Ok(out)
}
