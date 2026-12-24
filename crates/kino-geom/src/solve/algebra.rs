//! The little matrix arithmetic the camera solver needs.

pub type V3 = [f64; 3];
pub type M3 = [[f64; 3]; 3];

pub const ONE: M3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

pub fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn len(a: V3) -> f64 {
    dot(a, a).sqrt()
}

pub fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub fn mul(m: &M3, v: V3) -> V3 {
    [dot(m[0], v), dot(m[1], v), dot(m[2], v)]
}

pub fn mul_t(m: &M3, v: V3) -> V3 {
    std::array::from_fn(|i| m[0][i] * v[0] + m[1][i] * v[1] + m[2][i] * v[2])
}

pub fn times(a: &M3, b: &M3) -> M3 {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}

/// The turn around `w` by its length in radians.
pub fn turned(w: V3) -> M3 {
    let angle = len(w);
    if angle < 1e-12 {
        return ONE;
    }
    let k = w.map(|v| v / angle);
    let (s, c) = angle.sin_cos();
    let across = [[0.0, -k[2], k[1]], [k[2], 0.0, -k[0]], [-k[1], k[0], 0.0]];
    std::array::from_fn(|i| {
        std::array::from_fn(|j| ONE[i][j] * c + s * across[i][j] + (1.0 - c) * k[i] * k[j])
    })
}

/// Solves three equations.
pub fn solve_small(a: M3, b: V3) -> Option<V3> {
    let inv = inverse(&a)?;
    Some(mul(&inv, b))
}

pub fn inverse(a: &M3) -> Option<M3> {
    let c = [cross(a[1], a[2]), cross(a[2], a[0]), cross(a[0], a[1])];
    let det = dot(a[0], c[0]);
    (det.abs() > 1e-18).then(|| std::array::from_fn(|i| std::array::from_fn(|j| c[j][i] / det)))
}

/// Solves `a x = b` for a symmetric positive `a` of `n` rows. `None` when it is not positive.
pub fn solve_even(mut a: Vec<f64>, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let n = b.len();
    for j in 0..n {
        for k in 0..j {
            let left = a[j * n + k];
            if left != 0.0 {
                for i in j..n {
                    a[i * n + j] -= a[i * n + k] * left;
                }
            }
        }
        let top = a[j * n + j];
        if top <= 0.0 || !top.is_finite() {
            return None;
        }
        let root = top.sqrt();
        for i in j..n {
            a[i * n + j] /= root;
        }
    }
    for i in 0..n {
        let known: f64 = (0..i).map(|k| a[i * n + k] * b[k]).sum();
        b[i] = (b[i] - known) / a[i * n + i];
    }
    for i in (0..n).rev() {
        let known: f64 = (i + 1..n).map(|k| a[k * n + i] * b[k]).sum();
        b[i] = (b[i] - known) / a[i * n + i];
    }
    Some(b)
}
