//! `.stl` and `.obj` models: read once at import, so that a broken or empty file is refused with
//! its cause and a good one keeps its facts, `{format, triangles, size: [x, y, z]}` (`size` in the
//! file's own units; neither format names them).
//!
//! Nothing here draws a model: a GPU program reads the kept file with kino's own mesh reader.

use serde_json::{Value, json};

pub const STL_MIME: &str = "model/stl";
pub const OBJ_MIME: &str = "model/obj";

/// A binary STL's title and triangle count, then this many bytes for each triangle.
const STL_HEAD: usize = 84;
const STL_TRIANGLE: usize = 50;

/// The box around every point seen so far.
struct Bounds {
    low: [f32; 3],
    high: [f32; 3],
}

impl Bounds {
    fn new() -> Self {
        Self {
            low: [f32::INFINITY; 3],
            high: [f32::NEG_INFINITY; 3],
        }
    }

    /// Takes a point in; false for one that is not a real place.
    fn add(&mut self, point: [f32; 3]) -> bool {
        for (axis, value) in point.into_iter().enumerate() {
            self.low[axis] = self.low[axis].min(value);
            self.high[axis] = self.high[axis].max(value);
        }
        point.iter().all(|value| value.is_finite())
    }

    /// The facts of a model with `triangles`, or why it cannot be drawn.
    fn facts(&self, format: &str, triangles: usize) -> Result<Value, String> {
        let size: Vec<f64> = (0..3)
            .map(|axis| f64::from(self.high[axis]) - f64::from(self.low[axis]))
            .collect();
        if triangles == 0 || size.iter().filter(|side| **side > 0.0).count() < 2 {
            return Err(format!(
                "This {format} is empty: it holds no triangle with a surface. Export the model again."
            ));
        }
        let size: Vec<f64> = size.into_iter().map(short_number).collect();
        Ok(json!({ "format": format, "triangles": triangles, "size": size }))
    }
}

/// Four digits are enough to say how big a model is.
fn short_number(value: f64) -> f64 {
    if value <= 0.0 {
        return 0.0;
    }
    let scale = 10f64.powi(3 - value.log10().floor() as i32);
    (value * scale).round() / scale
}

fn broken(format: &str, why: &str) -> String {
    format!("This {format} is broken: {why}. Export the model again.")
}

/// An STL's facts, or one sentence saying why kino can't use it. A binary file is known by its
/// length, because many start with the word an ASCII one starts with.
pub fn check_stl(data: &[u8]) -> Result<Value, String> {
    let count = data
        .get(80..STL_HEAD)
        .map(|n| u32::from_le_bytes([n[0], n[1], n[2], n[3]]) as usize);
    let needed = count.map(|n| STL_HEAD + n * STL_TRIANGLE);
    let starts_solid = data.trim_ascii_start().starts_with(b"solid");
    if needed == Some(data.len()) || (!starts_solid && needed.is_some_and(|n| n <= data.len())) {
        return binary_stl(data, count.unwrap_or(0));
    }
    if starts_solid && let Ok(text) = std::str::from_utf8(data) {
        return ascii_stl(text);
    }
    match count {
        Some(count) => Err(broken(
            ".stl",
            &format!(
                "its header names {count} triangles, but the file ends after {}",
                (data.len() - STL_HEAD) / STL_TRIANGLE
            ),
        )),
        None => Err(broken(".stl", "it is too short to hold a model")),
    }
}

fn binary_stl(data: &[u8], count: usize) -> Result<Value, String> {
    let mut bounds = Bounds::new();
    let number =
        |at: usize| f32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
    for triangle in 0..count {
        // The first 12 bytes are its direction, which kino works out itself.
        let corners = STL_HEAD + triangle * STL_TRIANGLE + 12;
        for corner in 0..3 {
            let at = corners + corner * 12;
            if !bounds.add([number(at), number(at + 4), number(at + 8)]) {
                return Err(broken(".stl", "a corner is not a number"));
            }
        }
    }
    bounds.facts(".stl", count)
}

fn point<'a>(mut words: impl Iterator<Item = &'a str>) -> Option<[f32; 3]> {
    let mut next = || words.next()?.parse::<f32>().ok();
    Some([next()?, next()?, next()?])
}

fn ascii_stl(text: &str) -> Result<Value, String> {
    let mut bounds = Bounds::new();
    let (mut corners, mut triangles) = (0, 0);
    for line in text.lines() {
        let mut words = line.split_ascii_whitespace();
        match words.next().unwrap_or_default() {
            "vertex" => {
                corners += 1;
                if !point(words).is_some_and(|p| bounds.add(p)) {
                    return Err(broken(".stl", "a corner is not three numbers"));
                }
            }
            "endfacet" if corners == 3 => (corners, triangles) = (0, triangles + 1),
            "endfacet" => {
                return Err(broken(".stl", &format!("a triangle has {corners} corners")));
            }
            _ => {}
        }
    }
    if corners > 0 {
        return Err(broken(".stl", "it is cut short inside a triangle"));
    }
    bounds.facts(".stl", triangles)
}

/// An OBJ's facts, or one sentence saying why kino can't use it. A face of more than 3 corners
/// counts as the triangles it is cut into. `materials` names its color file, which is not read.
pub fn check_obj(data: &[u8]) -> Result<Value, String> {
    let text = String::from_utf8_lossy(data);
    let mut bounds = Bounds::new();
    let (mut points, mut triangles, mut highest) = (0i64, 0usize, 0i64);
    let mut materials = None;
    for line in text.lines() {
        let mut words = line.split_ascii_whitespace();
        match words.next().unwrap_or_default() {
            "v" => {
                points += 1;
                if !point(words).is_some_and(|p| bounds.add(p)) {
                    return Err(broken(".obj", "a point is not three numbers"));
                }
            }
            "f" => {
                let mut corners = 0usize;
                for word in words.take_while(|word| !word.starts_with('#')) {
                    // `7`, `7/2`, `7//3`, `7/2/3`, or counted back from the last point: `-1`.
                    let named = word.split('/').next().and_then(|n| n.parse::<i64>().ok());
                    let Some(named) = named.filter(|n| *n != 0 && points + n >= 0) else {
                        return Err(broken(".obj", "a face names a point that is not there"));
                    };
                    highest = highest.max(named);
                    corners += 1;
                }
                if corners < 3 {
                    return Err(broken(".obj", &format!("a face has {corners} corners")));
                }
                triangles += corners - 2;
            }
            "mtllib" => {
                materials = materials.or_else(|| {
                    let name: String = words.collect::<Vec<_>>().join(" ");
                    Some(name.chars().take(80).collect::<String>())
                });
            }
            _ => {}
        }
    }
    if highest > points {
        return Err(broken(
            ".obj",
            &format!("a face names point {highest}, but the file has {points}"),
        ));
    }
    let mut facts = bounds.facts(".obj", triangles)?;
    if let Some(name) = materials.filter(|name| !name.is_empty()) {
        facts["materials"] = json!(name);
    }
    Ok(facts)
}

/// "69,666": a count as people read it.
pub fn count_text(count: u64) -> String {
    let digits = count.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// "69,666 triangles, 24 x 31 x 40 units": a kept model's facts, or "" for one with none.
pub fn facts_text(model: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(triangles) = model.get("triangles").and_then(Value::as_u64) {
        parts.push(format!("{} triangles", count_text(triangles)));
    }
    if let Some(size) = model.get("size").and_then(Value::as_array) {
        let sides: Vec<String> = size
            .iter()
            .filter_map(Value::as_f64)
            .map(|side| side.to_string())
            .collect();
        parts.push(format!("{} units", sides.join(" x ")));
    }
    parts.join(", ")
}

/// A box of 12 triangles, 2 by 3 by 4, as a binary STL (tests).
#[cfg(test)]
pub(crate) fn box_stl() -> Vec<u8> {
    let corner = |n: usize| {
        [
            if n & 1 == 0 { 0f32 } else { 2.0 },
            if n & 2 == 0 { 0.0 } else { 3.0 },
            if n & 4 == 0 { 0.0 } else { 4.0 },
        ]
    };
    let sides: [[usize; 4]; 6] = [
        [0, 2, 3, 1],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
    ];
    let mut out = vec![0u8; 80];
    out.extend(12u32.to_le_bytes());
    for [a, b, c, d] in sides {
        for triangle in [[a, b, c], [a, c, d]] {
            out.extend([0u8; 12]);
            for n in triangle {
                for value in corner(n) {
                    out.extend(value.to_le_bytes());
                }
            }
            out.extend([0u8; 2]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASCII: &str = "solid tile\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 2 0 0\nvertex 2 3 0\nendloop\nendfacet\nendsolid tile\n";

    #[test]
    fn an_stl_gives_its_triangles_and_size_or_says_what_is_broken() {
        let facts = json!({ "format": ".stl", "triangles": 12, "size": [2.0, 3.0, 4.0] });
        let binary = box_stl();
        assert_eq!(check_stl(&binary).unwrap(), facts);
        // Many binary files start with the ASCII word, and some have bytes after the triangles.
        let mut solid = binary.clone();
        solid[..5].copy_from_slice(b"solid");
        assert_eq!(check_stl(&solid).unwrap(), facts);
        assert_eq!(check_stl(&[&binary[..], b"more"].concat()).unwrap(), facts);
        assert_eq!(
            check_stl(ASCII.as_bytes()).unwrap(),
            json!({ "format": ".stl", "triangles": 1, "size": [2.0, 3.0, 0.0] })
        );
        let mut odd = binary.clone();
        odd[96..100].copy_from_slice(&f32::NAN.to_le_bytes());
        for (bytes, said) in [
            (
                binary[..200].to_vec(),
                "names 12 triangles, but the file ends after 2",
            ),
            (vec![0; 84], "holds no triangle"),
            (vec![0; 134], "holds no triangle"),
            (b"hello".to_vec(), "too short"),
            (odd, "a corner is not a number"),
            (b"solid x\nendsolid x\n".to_vec(), "holds no triangle"),
            (
                ASCII.as_bytes()[..90].to_vec(),
                "cut short inside a triangle",
            ),
            (
                ASCII.replace("vertex 2 0 0\n", "").into_bytes(),
                "a triangle has 2 corners",
            ),
        ] {
            let refusal = check_stl(&bytes).unwrap_err();
            assert!(refusal.contains(said), "{said}: {refusal}");
        }
    }

    #[test]
    fn an_obj_gives_its_triangles_and_size_or_says_what_is_broken() {
        let tile = "# tile\nmtllib my tile.mtl\nv 0 0 0\nv 2 0 0\nv 2 3 0\nv 0 3 0\n";
        let face = |line: &str| check_obj(format!("{tile}{line}\n").as_bytes());
        for line in [
            "f 1 2 3 4",
            "f 1/1 2/2 3/3 4/4",
            "f 1//1 2//1 3//1 4//1",
            "f -4 -3 -2 -1",
        ] {
            assert_eq!(
                face(line).unwrap(),
                json!({ "format": ".obj", "triangles": 2, "size": [2.0, 3.0, 0.0],
                    "materials": "my tile.mtl" })
            );
        }
        for (line, said) in [
            ("", "holds no triangle"),
            ("f 1 2", "a face has 2 corners"),
            ("f 1 2 9", "a face names point 9, but the file has 4"),
            ("f 1 2 -9", "names a point that is not there"),
            ("v 1 two 3", "a point is not three numbers"),
        ] {
            let refusal = face(line).unwrap_err();
            assert!(refusal.contains(said), "{said}: {refusal}");
        }
        assert_eq!(
            facts_text(&json!({ "triangles": 1234567, "size": [short_number(24.123456), 3.0] })),
            "1,234,567 triangles, 24.12 x 3 units"
        );
    }
}
