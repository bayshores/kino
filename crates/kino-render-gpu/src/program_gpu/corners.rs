//! The corners of dots and of a bent surface, named so that the GPU works each one out once
//! instead of once per triangle that touches it.

use wgpu::util::DeviceExt;

/// The numbers `vs_dots` and `vs_mesh` give to one square's corners, two triangles long. The last
/// two of its first triangle are also the first two of its second one.
const SQUARE: [u32; 6] = [0, 1, 2, 2, 1, 5];

/// Vertex numbers for a surface of `grid` by `grid` squares; 0 is one lone square, for dots.
fn corners(grid: u32) -> Vec<u32> {
    if grid == 0 {
        return SQUARE.to_vec();
    }
    // Every square that touches a grid point calls it by the same number.
    let point = |x: u32, y: u32| {
        let (left, top) = (x.min(grid - 1), y.min(grid - 1));
        let corner = match (x > left, y > top) {
            (false, false) => 0,
            (true, false) => 1,
            (false, true) => 2,
            (true, true) => 5,
        };
        (top * grid + left) * 6 + corner
    };
    let squares = (0..grid).flat_map(|y| (0..grid).map(move |x| (x, y)));
    squares
        .flat_map(|(x, y)| {
            let [a, b, c, d] = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(i, j)| point(x + i, y + j));
            [a, b, c, c, b, d]
        })
        .collect()
}

pub(super) fn buffer(device: &wgpu::Device, grid: u32) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("program-corners"),
        contents: bytemuck::cast_slice(&corners(grid)),
        usage: wgpu::BufferUsages::INDEX,
    })
}

#[cfg(test)]
mod tests {
    use super::corners;

    #[test]
    fn a_shared_corner_stands_where_each_square_puts_it() {
        let grid = 5;
        let at = |v: u32| {
            let square = v / 6;
            let (dx, dy) = [(0, 0), (1, 0), (0, 1), (0, 1), (1, 0), (1, 1)][(v % 6) as usize];
            (square % grid + dx, square / grid + dy)
        };
        let named = corners(grid);
        let plain: Vec<_> = (0..6 * grid * grid).map(at).collect();
        assert_eq!(named.iter().map(|v| at(*v)).collect::<Vec<_>>(), plain);
        let mut points = named;
        points.sort_unstable();
        points.dedup();
        assert_eq!(points.len() as u32, (grid + 1) * (grid + 1));
    }
}
