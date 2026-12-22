//! `.obj`: corners and faces. Colors count when they stand after a corner's place; the .mtl file
//! beside it is not read.

use super::{Mesh, linear};

pub(super) fn read(bytes: &[u8]) -> Result<Mesh, String> {
    let text = String::from_utf8_lossy(bytes);
    let mut out = Mesh::default();
    let mut corners: Vec<u32> = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let mut words = line.split_ascii_whitespace();
        match words.next() {
            Some("v") => {
                let mut numbers = [f32::NAN; 6];
                for (to, word) in numbers.iter_mut().zip(words) {
                    *to = word.parse().unwrap_or(f32::NAN);
                }
                let [x, y, z, r, g, b] = numbers;
                out.points.push([x, y, z]);
                if b.is_finite() {
                    out.colors.resize(out.points.len() - 1, [1.0; 3]);
                    out.colors
                        .push([r, g, b].map(|c| linear(c.clamp(0.0, 1.0))));
                }
            }
            Some("f") => {
                corners.clear();
                for word in words {
                    let first = word.split('/').next().unwrap_or_default();
                    let there = out.points.len() as i64;
                    let at = match first.parse::<i64>() {
                        Ok(n) if n > 0 && n <= there => n - 1,
                        // Counted back from the newest corner.
                        Ok(n) if n < 0 && n + there >= 0 => n + there,
                        _ => {
                            return Err(format!(
                                "line {} of this .obj names a corner that is not there",
                                index + 1
                            ));
                        }
                    };
                    corners.push(at as u32);
                }
                for pair in corners.get(1..).unwrap_or_default().windows(2) {
                    out.triangles.push([corners[0], pair[0], pair[1]]);
                }
            }
            _ => {}
        }
    }
    if !out.colors.is_empty() {
        out.colors.resize(out.points.len(), [1.0; 3]);
    }
    Ok(out)
}
