//! `.stl`: loose triangles, as text or as numbers. They stand on z with their front toward -y.

use super::Mesh;

fn upright([x, y, z]: [f32; 3]) -> [f32; 3] {
    [x, z, -y]
}

pub(super) fn read(bytes: &[u8]) -> Result<Mesh, String> {
    let points = if let Some(points) = numbers(bytes) {
        points
    } else if bytes.trim_ascii_start().starts_with(b"solid") {
        text(bytes)
    } else {
        return Err("this .stl is cut short, or is not an .stl file".into());
    };
    let triangles = (0..points.len() as u32 / 3)
        .map(|t| [t * 3, t * 3 + 1, t * 3 + 2])
        .collect();
    Ok(Mesh {
        points,
        triangles,
        ..Mesh::default()
    })
}

/// 80 bytes of anything, a count, then 50 bytes a triangle. Many of these start with "solid" too.
fn numbers(bytes: &[u8]) -> Option<Vec<[f32; 3]>> {
    let count = u32::from_le_bytes(bytes.get(80..84)?.try_into().ok()?) as usize;
    let body = bytes.get(84..84 + count.checked_mul(50)?)?;
    (count > 0).then(|| {
        body.as_chunks::<50>()
            .0
            .iter()
            .flat_map(|triangle| {
                [12, 24, 36].map(|at| {
                    upright([0, 4, 8].map(|n| {
                        let four = &triangle[at + n..at + n + 4];
                        f32::from_le_bytes([four[0], four[1], four[2], four[3]])
                    }))
                })
            })
            .collect()
    })
}

fn text(bytes: &[u8]) -> Vec<[f32; 3]> {
    let text = String::from_utf8_lossy(bytes);
    let mut points = Vec::new();
    let mut words = text.split_ascii_whitespace();
    while let Some(word) = words.next() {
        if word == "vertex" {
            points.push(upright(std::array::from_fn(|_| {
                words
                    .next()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(f32::NAN)
            })));
        }
    }
    points
}
