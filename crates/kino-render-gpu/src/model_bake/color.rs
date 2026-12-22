//! The color of a place on a model: its material's, its picture's and that of its corners together.

use kino_geom::mesh::Mesh;

use super::tree::{V3, dot, sub};

/// The largest picture read, a side.
const MOST: u32 = 16_384;

struct Picture {
    wide: usize,
    tall: usize,
    /// In linear light.
    dots: Vec<[f32; 3]>,
}

pub(super) struct Painter<'a> {
    mesh: &'a Mesh,
    pictures: Vec<Picture>,
}

fn linear(c: u8) -> f32 {
    let c = f32::from(c) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn shown(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let c = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (c * 255.0).round() as u8
}

impl Picture {
    fn read(bytes: &[u8]) -> Result<Self, String> {
        let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|e| e.to_string())?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MOST);
        limits.max_image_height = Some(MOST);
        reader.limits(limits);
        let read = reader
            .decode()
            .map_err(|e| format!("a picture on this 3D model cannot be read: {e}"))?;
        let curve: [f32; 256] = std::array::from_fn(|c| linear(c as u8));
        let read = read.into_rgb8();
        Ok(Self {
            wide: read.width() as usize,
            tall: read.height() as usize,
            dots: read
                .pixels()
                .map(|p| p.0.map(|c| curve[c as usize]))
                .collect(),
        })
    }

    /// Half as large a side, each dot the middle of four.
    fn halved(&self) -> Self {
        let (wide, tall) = ((self.wide / 2).max(1), (self.tall / 2).max(1));
        let at =
            |x: usize, y: usize| self.dots[y.min(self.tall - 1) * self.wide + x.min(self.wide - 1)];
        let dots = (0..wide * tall)
            .map(|i| {
                let (x, y) = (i % wide * 2, i / wide * 2);
                let four = [at(x, y), at(x + 1, y), at(x, y + 1), at(x + 1, y + 1)];
                std::array::from_fn(|k| four.iter().map(|c| c[k]).sum::<f32>() * 0.25)
            })
            .collect();
        Self { wide, tall, dots }
    }

    fn at(&self, uv: [f32; 2]) -> V3 {
        let [x, y] = [(uv[0], self.wide), (uv[1], self.tall)]
            .map(|(at, size)| at.rem_euclid(1.0) * size as f32 - 0.5);
        let (left, top) = (x.floor(), y.floor());
        let (fx, fy) = (x - left, y - top);
        let dot = |dx: i64, dy: i64| {
            let x = (left as i64 + dx).rem_euclid(self.wide as i64) as usize;
            let y = (top as i64 + dy).rem_euclid(self.tall as i64) as usize;
            self.dots[y * self.wide + x]
        };
        let (a, b, c, d) = (dot(0, 0), dot(1, 0), dot(0, 1), dot(1, 1));
        std::array::from_fn(|k| {
            (a[k] * (1.0 - fx) + b[k] * fx) * (1.0 - fy) + (c[k] * (1.0 - fx) + d[k] * fx) * fy
        })
    }
}

impl<'a> Painter<'a> {
    /// Nothing for a model that has no colors. Its pictures are made as coarse as the cells, which
    /// would otherwise pick single dots out of them.
    pub(super) fn new(mesh: &'a Mesh, height: f32, cell: f32) -> Result<Option<Self>, String> {
        if !mesh.has_color() {
            return Ok(None);
        }
        let mut pictures = Vec::new();
        for (n, bytes) in mesh.pictures.iter().enumerate() {
            let mut picture = Picture::read(bytes)?;
            let (mut on_model, mut on_picture) = (0.0_f64, 0.0_f64);
            let mut first = 0;
            for paint in &mesh.paints {
                let run = first..paint.end;
                first = paint.end;
                if paint.picture != Some(n) {
                    continue;
                }
                for t in &mesh.triangles[run] {
                    let [a, b, c] = t.map(|i| mesh.points[i as usize]);
                    let (u, v) = (sub(b, a), sub(c, a));
                    let square = dot(u, u) * dot(v, v) - dot(u, v) * dot(u, v);
                    on_model += f64::from(square.max(0.0).sqrt());
                    let [a, b, c] = t.map(|i| mesh.uvs[i as usize]);
                    let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
                    on_picture += f64::from(area.abs());
                }
            }
            let dots = (picture.wide * picture.tall) as f64;
            let side = f64::from(cell * height);
            let mut a_cell = (on_picture * dots / on_model.max(1e-30)).sqrt() * side;
            while a_cell > 1.5 && picture.wide.min(picture.tall) > 4 {
                picture = picture.halved();
                a_cell *= 0.5;
            }
            pictures.push(picture);
        }
        Ok(Some(Self { mesh, pictures }))
    }

    /// The color at `at` on triangle `t`, whose corners are `corners` and stand at `places`.
    pub(super) fn at(&self, t: usize, corners: [u32; 3], places: &[V3; 3], at: V3) -> [u8; 4] {
        let [a, b, c] = *places;
        let (u, v, w) = (sub(b, a), sub(c, a), sub(at, a));
        let (uu, uv, vv) = (dot(u, u), dot(u, v), dot(v, v));
        let (wu, wv) = (dot(w, u), dot(w, v));
        let down = (uu * vv - uv * uv).max(1e-30);
        let second = ((vv * wu - uv * wv) / down).clamp(0.0, 1.0);
        let third = ((uu * wv - uv * wu) / down).clamp(0.0, 1.0 - second);
        let shares = [1.0 - second - third, second, third];
        let mut color = [1.0; 3];
        if !self.mesh.colors.is_empty() {
            let own = corners.map(|i| self.mesh.colors[i as usize]);
            color = std::array::from_fn(|k| (0..3).map(|c| own[c][k] * shares[c]).sum());
        }
        if let Some(paint) = self.mesh.paint_of(t) {
            let picture = paint.picture.map(|n| {
                let uvs = corners.map(|i| self.mesh.uvs[i as usize]);
                let uv = std::array::from_fn(|k| (0..3).map(|c| uvs[c][k] * shares[c]).sum());
                self.pictures[n].at(uv)
            });
            let picture = picture.unwrap_or([1.0; 3]);
            color = std::array::from_fn(|k| color[k] * paint.color[k] * picture[k]);
        }
        let [r, g, b] = color.map(shown);
        [r, g, b, 255]
    }
}
