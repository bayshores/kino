//! Turns the triangles of a 3D file into what a program reads of it (`//! model bust`): how far
//! every place around it is from its surface, below 0 inside; its color there; and places spread
//! evenly over it. All in heights of the model, around its middle, in scene axes: x right, y down,
//! z away from the viewer.

mod color;
mod sheets;
mod tree;

use half::f16;
use kino_geom::mesh::Mesh;
use rayon::prelude::*;

use tree::{Near, Tree, V3, along, cross, long, sub};

/// Goes up when the same file bakes to something else, so kept results are made again.
pub const BAKE_VERSION: u32 = 1;
/// Cells along the longest side of a model.
pub const CELLS: usize = 224;
/// Cells of air around it on every side.
const AIR: usize = 4;
/// Places on its surface for dots.
pub const SPOTS: usize = 65_536;
/// Anything thinner than a cell would fall between them, so it is kept this many cells thick.
const LEAST: f32 = 1.1;

/// A place on the surface, as its shader reads it.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ModelSpot {
    pub at: [f32; 3],
    /// Red, green, blue in bytes, lowest first.
    pub color: u32,
    pub normal: [f32; 3],
    pub empty: f32,
}

/// Everything a program reads of one model.
#[derive(Debug, Clone, PartialEq)]
pub struct BakedModel {
    /// Cells across, down and away.
    pub cells: [u32; 3],
    /// The side of one, in heights.
    pub cell: f32,
    /// Half its box, in heights.
    pub half: V3,
    /// Bits of an f16 for each cell.
    pub distances: Vec<u16>,
    /// The color of the nearest surface for each cell; empty when the file has no colors.
    pub colors: Vec<[u8; 4]>,
    pub spots: Vec<ModelSpot>,
}

/// The color of a model whose file says none.
pub const PLAIN: [u8; 4] = [204, 204, 204, 255];

const MAGIC: &[u8; 8] = b"kinomod1";

impl BakedModel {
    pub fn bytes(&self) -> usize {
        self.distances.len() * 2 + self.colors.len() * 4 + self.spots.len() * 32
    }

    /// For a file beside the project; `from_bytes` reads it.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.bytes() + 64);
        out.extend(MAGIC);
        out.extend(bytemuck::cast_slice(&self.cells));
        out.extend(self.cell.to_le_bytes());
        out.extend(bytemuck::cast_slice(&self.half));
        out.extend((self.colors.len() as u32).to_le_bytes());
        out.extend((self.spots.len() as u32).to_le_bytes());
        out.extend::<&[u8]>(bytemuck::cast_slice(&self.distances));
        out.extend::<&[u8]>(bytemuck::cast_slice(&self.colors));
        out.extend::<&[u8]>(bytemuck::cast_slice(&self.spots));
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let rest = bytes.strip_prefix(MAGIC)?;
        let (head, rest) = rest.split_at_checked(36)?;
        let word = |i: usize| head[i * 4..i * 4 + 4].try_into().map(u32::from_le_bytes);
        let part = |i: usize| word(i).map(f32::from_bits);
        let cells = [word(0).ok()?, word(1).ok()?, word(2).ok()?];
        let count = cells.iter().try_fold(1_usize, |n, c| {
            (*c > 0 && *c < 1_024).then(|| n * *c as usize)
        })?;
        let (colors, spots) = (word(7).ok()? as usize, word(8).ok()? as usize);
        if !(colors == 0 || colors == count) || spots == 0 || spots > SPOTS {
            return None;
        }
        let (distances, rest) = rest.split_at_checked(count * 2)?;
        let (painted, places) = rest.split_at_checked(colors * 4)?;
        (places.len() == spots * 32).then(|| Self {
            cells,
            cell: part(3).unwrap_or_default(),
            half: [4, 5, 6].map(|i| part(i).unwrap_or_default()),
            distances: bytemuck::pod_collect_to_vec(distances),
            colors: bytemuck::pod_collect_to_vec(painted),
            spots: bytemuck::pod_collect_to_vec(places),
        })
    }
}

/// The cells around a model, and what is known of each.
struct Grid {
    cells: [usize; 3],
    cell: f32,
}

impl Grid {
    fn count(&self) -> usize {
        self.cells.iter().product()
    }
    fn place(&self, at: [usize; 3]) -> V3 {
        std::array::from_fn(|k| (at[k] as f32 + 0.5 - self.cells[k] as f32 * 0.5) * self.cell)
    }
    fn of(&self, i: usize) -> [usize; 3] {
        let [x, y, _] = self.cells;
        [i % x, i / x % y, i / (x * y)]
    }
    fn index(&self, [x, y, z]: [usize; 3]) -> usize {
        (z * self.cells[1] + y) * self.cells[0] + x
    }
}

fn inside(around: f32) -> bool {
    around.abs() > 0.5
}

/// Bakes `mesh` with `cells` cells along its longest side ([`CELLS`] is the usual).
pub fn bake_model(mesh: &Mesh, cells: usize) -> Result<BakedModel, String> {
    let used = || {
        mesh.triangles
            .iter()
            .flatten()
            .map(|i| mesh.points[*i as usize])
    };
    let (mut low, mut high) = ([f32::MAX; 3], [f32::MIN; 3]);
    for p in used() {
        for k in 0..3 {
            low[k] = low[k].min(p[k]);
            high[k] = high[k].max(p[k]);
        }
    }
    let wide = sub(high, low);
    let longest = wide.iter().fold(0.0_f32, |a, b| a.max(*b));
    if !(longest > 0.0 && longest.is_finite()) {
        return Err("this 3D file has no size".into());
    }
    // A thing that lies flat has hardly any height to measure it by.
    let height = wide[1].max(longest * 0.02);
    let middle: V3 = std::array::from_fn(|k| (low[k] + high[k]) * 0.5);
    let stand = |i: u32| {
        let p = sub(mesh.points[i as usize], middle);
        [p[0] / height, -p[1] / height, -p[2] / height]
    };
    let mut corners: Vec<[V3; 3]> = mesh.triangles.par_iter().map(|t| t.map(stand)).collect();
    let mut triangles = mesh.triangles.clone();
    sheets::face_the_same_way(&mut corners, &mut triangles, longest / height);

    let half = wide.map(|n| n / height * 0.5);
    let cell = longest / height / cells as f32;
    let grid = Grid {
        cells: half.map(|n| (2.0 * n / cell).ceil().max(1.0) as usize + 2 * AIR),
        cell,
    };
    let tree = Tree::new(&corners);
    let everywhere = |i: usize| grid.place(grid.of(i));
    // Neighbors ask one after the other, each starting from what the last one found.
    let row = grid.cells[0];
    let found: Vec<(Near, f32)> = (0..grid.count() / row)
        .into_par_iter()
        .flat_map_iter(|line| {
            let mut known = f32::MAX;
            let (tree, grid) = (&tree, &grid);
            (0..row).map(move |x| {
                let p = grid.place(grid.of(line * row + x));
                let near = tree
                    .nearest(p, known)
                    .or_else(|| tree.nearest(p, f32::MAX))
                    .unwrap_or(Near {
                        far: 0.0,
                        triangle: 0,
                        at: p,
                    });
                known = (near.far + grid.cell) * 1.001;
                (near, tree.around(p))
            })
        })
        .collect();

    let caps = sheets::over_holes(&grid, &found);
    let caps = (!caps.is_empty()).then(|| Tree::new(&caps));
    let distances: Vec<u16> = (found.par_iter().enumerate())
        .map(|(i, (near, around))| {
            let cap = caps
                .as_ref()
                .and_then(|caps| caps.nearest(everywhere(i), near.far));
            let far = cap.map_or(near.far, |cap| cap.far);
            let signed = if inside(*around) {
                -far
            } else if cap.is_none() && far < 4.0 * cell && thin(&tree, everywhere(i), near, cell) {
                let less = (2.0 - far / cell * 0.5).clamp(0.0, 1.0);
                far - 0.5 * LEAST * cell * less
            } else {
                far
            };
            f16::from_f32(signed).to_bits()
        })
        .collect();

    let paint = color::Painter::new(mesh, height, cell)?;
    let on_mesh = |paint: &color::Painter, t: u32, at: V3| {
        let t = t as usize;
        paint.at(t, triangles[t], &corners[t], at)
    };
    let colors = match &paint {
        Some(paint) => (found.par_iter())
            .map(|(near, _)| on_mesh(paint, tree.from[near.triangle as usize], near.at))
            .collect(),
        None => Vec::new(),
    };
    let spots = spread(&tree, cell, |t, at| match &paint {
        Some(paint) => on_mesh(paint, t, at),
        None => PLAIN,
    });
    Ok(BakedModel {
        cells: grid.cells.map(|n| n as u32),
        cell,
        half,
        distances,
        colors,
        spots,
    })
}

/// Whether the surface nearest to `p`, which is outside, has the outside right behind it too.
fn thin(tree: &Tree, p: V3, near: &Near, cell: f32) -> bool {
    let mut way = sub(near.at, p);
    if near.far < cell * 0.01 {
        let [a, b, c] = tree.corners[near.triangle as usize];
        way = cross(sub(b, a), sub(c, a)).map(|n| -n);
    }
    let behind = along(near.at, way, 0.7 * cell / long(way).max(1e-20));
    !inside(tree.around(behind))
}

/// Places over the whole surface, as many on each piece as it is large. They are in the order of
/// the tree, so places that follow each other lie close together.
fn spread(tree: &Tree, cell: f32, color: impl Fn(u32, V3) -> [u8; 4] + Sync) -> Vec<ModelSpot> {
    let face = |t: &[V3; 3]| cross(sub(t[1], t[0]), sub(t[2], t[0]));
    let mut upto = Vec::with_capacity(tree.corners.len());
    let mut sum = 0.0_f64;
    for t in &tree.corners {
        sum += f64::from(long(face(t)));
        upto.push(sum);
    }
    // Twice as many as needed: what lies buried inside the model shows nowhere and is left out.
    let tried = SPOTS * 2;
    let all: Vec<ModelSpot> = (0..tried)
        .into_par_iter()
        .filter_map(|i| {
            let want = (i as f64 + 0.5) / tried as f64 * sum;
            let t = upto.partition_point(|n| *n <= want).min(upto.len() - 1);
            let [a, b, c] = tree.corners[t];
            // Two numbers that fill a square evenly (Roberts' R2), folded into the triangle.
            let mut u = (i as f64 * 0.754_877_666_246_69).fract() as f32;
            let mut v = (i as f64 * 0.569_840_290_998_05).fract() as f32;
            if u + v > 1.0 {
                (u, v) = (1.0 - u, 1.0 - v);
            }
            let at = along(along(a, sub(b, a), u), sub(c, a), v);
            let n = face(&[a, b, c]);
            let mut normal = n.map(|k| k / long(n).max(1e-20));
            let front = inside(tree.around(along(at, normal, 0.7 * cell)));
            let back = inside(tree.around(along(at, normal, -0.7 * cell)));
            if front && back {
                return None;
            }
            if front {
                normal = normal.map(|k| -k);
            }
            Some(ModelSpot {
                at,
                color: u32::from_le_bytes(color(tree.from[t], at)),
                normal,
                empty: 0.0,
            })
        })
        .collect();
    let count = all.len().clamp(1, SPOTS);
    (0..count)
        .filter_map(|i| all.get(i * all.len() / count).copied())
        .collect()
}

#[cfg(test)]
mod tests;
