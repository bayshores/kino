use half::f16;
use kino_geom::mesh::{Mesh, Paint};

use super::tree::dot;
use super::*;

/// A ball of radius 1 in `rings` rings, without the faces `skip` names, some of them turned over.
fn ball(rings: u32, skip: impl Fn([f32; 3]) -> bool, turn: bool) -> Mesh {
    let point = |i: u32, j: u32| {
        let (a, b) = (
            i as f32 / rings as f32 * std::f32::consts::PI,
            j as f32 / rings as f32 * std::f32::consts::TAU,
        );
        [a.sin() * b.cos(), a.cos(), a.sin() * b.sin()]
    };
    let mut mesh = Mesh::default();
    for i in 0..rings {
        for j in 0..rings {
            let four = [
                point(i, j),
                point(i, j + 1),
                point(i + 1, j + 1),
                point(i + 1, j),
            ];
            if skip(four[0]) {
                continue;
            }
            let n = mesh.points.len() as u32;
            mesh.points.extend(four);
            for (k, mut t) in [[n, n + 1, n + 2], [n, n + 2, n + 3]]
                .into_iter()
                .enumerate()
            {
                if turn && (i + j + k as u32).is_multiple_of(2) {
                    t.swap(1, 2);
                }
                let [a, b, c] = t.map(|i| mesh.points[i as usize]);
                if a != b && b != c && a != c {
                    mesh.triangles.push(t);
                }
            }
        }
    }
    mesh
}

/// The distance in the cell nearest to `p`, in heights.
fn at(model: &BakedModel, p: [f32; 3]) -> f32 {
    let [x, y, z] = std::array::from_fn(|k| {
        let n = p[k] / model.cell + model.cells[k] as f32 * 0.5;
        (n as usize).min(model.cells[k] as usize - 1)
    });
    let [wide, tall, _] = model.cells.map(|n| n as usize);
    f16::from_bits(model.distances[(z * tall + y) * wide + x]).to_f32()
}

#[test]
fn a_ball_is_solid_even_with_a_hole_and_triangles_that_face_both_ways() {
    // Its height is 2, so its radius is half a height.
    for (skip, turn) in [(2.0, false), (2.0, true), (0.9, false), (0.9, true)] {
        let mesh = ball(24, |p| p[1] > skip, turn);
        let model = bake_model(&mesh, 40).unwrap();
        for (p, want) in [
            ([0.0, 0.0, 0.0], -0.5),
            ([0.3, 0.0, 0.0], -0.2),
            ([0.0, 0.0, -0.4], -0.1),
            ([0.0, 0.52, 0.0], 0.02),
        ] {
            let got = at(&model, p);
            assert!(
                (got - want).abs() < 0.05,
                "{skip} {turn}: {got} at {p:?}, not {want}"
            );
        }
        // Past the hole it is outside, and nowhere does the distance jump from cell to cell.
        assert!(at(&model, [0.0, -0.56, 0.0]) > 0.0);
        let row = model.cells[0] as usize * model.cells[1] as usize;
        let far = |bits: &u16| f16::from_bits(*bits).to_f32();
        let jump = (model.distances.iter().zip(&model.distances[row..]))
            .map(|(a, b)| (far(a) - far(b)).abs())
            .fold(0.0, f32::max);
        assert!(
            jump < model.cell * 1.7,
            "{skip} {turn}: {jump} between cells of {}",
            model.cell
        );
        let out = (model.spots.iter()).all(|s| dot(s.at, s.normal) > 0.0);
        assert!(
            out && model.spots.len() == SPOTS,
            "every spot looks outward"
        );
        assert_eq!(BakedModel::from_bytes(&model.to_bytes()), Some(model));
    }
}

#[test]
fn a_sheet_keeps_a_thickness_and_its_color() {
    let mesh = Mesh {
        points: vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ],
        triangles: vec![[0, 1, 2], [0, 2, 3]],
        paints: vec![Paint {
            end: 2,
            color: [1.0, 0.0, 0.0],
            picture: None,
        }],
        ..Mesh::default()
    };
    let model = bake_model(&mesh, 32).unwrap();
    assert!(at(&model, [0.0; 3]) < 0.0);
    assert!(at(&model, [0.0, 0.0, 0.1]) > 0.05);
    assert_eq!(model.colors[0], [255, 0, 0, 255]);
    let left = model.spots.iter().filter(|s| s.at[0] < 0.0).count();
    assert!(
        left.abs_diff(SPOTS / 2) < SPOTS / 50,
        "{left} of {SPOTS} on the left half"
    );
}

/// How long a real file takes: `KINO_MODEL=<file> cargo test --release -p kino-render-gpu -- --ignored bakes_a_file --nocapture`.
#[test]
#[ignore = "reads a file named by hand"]
fn bakes_a_file() {
    let path = std::env::var("KINO_MODEL").unwrap();
    let ending = path.rsplit('.').next().unwrap();
    let kind = kino_geom::mesh::MeshKind::of_ending(ending).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let from = std::time::Instant::now();
    let mesh = kino_geom::mesh::read_mesh(&bytes, kind).unwrap();
    let read = from.elapsed();
    let model = bake_model(&mesh, CELLS).unwrap();
    println!(
        "{} triangles, read in {read:?}, baked in {:?}: {:?} cells, half {:?}, {} bytes, {} spots",
        mesh.triangles.len(),
        from.elapsed() - read,
        model.cells,
        model.half,
        model.bytes(),
        model.spots.len()
    );
}
