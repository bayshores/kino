//! The triangles of a model sorted into boxes within boxes, so that "what is nearest to this place"
//! and "is this place inside" look at a few of them instead of a million.

pub type V3 = [f32; 3];

pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub fn along(a: V3, b: V3, t: f32) -> V3 {
    [a[0] + b[0] * t, a[1] + b[1] * t, a[2] + b[2] * t]
}
pub fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
pub fn long(a: V3) -> f32 {
    dot(a, a).sqrt()
}

/// Triangles in the smallest box.
const LEAF: usize = 4;
/// A box this many times its own reach away counts as one flat piece.
const AWAY: f32 = 2.2;

#[derive(Clone, Copy, Default)]
struct Node {
    low: V3,
    high: V3,
    /// Of a smallest box: its first triangle and how many; of any other: where its second half is.
    first: u32,
    count: u32,
    middle: V3,
    /// The areas of its triangles times the way they face, added up.
    faces: V3,
    /// How far its triangles reach from `middle`, squared and times `AWAY` squared.
    reach: f32,
    area: f32,
}

/// What lies nearest to a place.
#[derive(Clone, Copy)]
pub struct Near {
    pub far: f32,
    pub triangle: u32,
    pub at: V3,
}

pub struct Tree {
    nodes: Vec<Node>,
    /// The corners, in the order of the boxes: neighbors in this list lie close together.
    pub corners: Vec<[V3; 3]>,
    /// Which triangle of the file each one is.
    pub from: Vec<u32>,
}

fn build(nodes: &mut [Node], items: &mut [(V3, u32)], first: u32, at: u32, corners: &[[V3; 3]]) {
    let leaves = items.len().div_ceil(LEAF);
    if leaves <= 1 {
        let mut node = Node {
            low: [f32::MAX; 3],
            high: [f32::MIN; 3],
            first,
            count: items.len() as u32,
            ..Node::default()
        };
        let mut weight = 0.0;
        for (middle, t) in items.iter() {
            let [a, b, c] = corners[*t as usize];
            for p in [a, b, c] {
                for k in 0..3 {
                    node.low[k] = node.low[k].min(p[k]);
                    node.high[k] = node.high[k].max(p[k]);
                }
            }
            let face = cross(sub(b, a), sub(c, a)).map(|n| n * 0.5);
            let area = long(face);
            node.faces = along(node.faces, face, 1.0);
            node.middle = along(node.middle, *middle, area);
            weight += area;
        }
        node.middle = finish(&node, weight);
        node.area = weight;
        node.reach = reach(&node);
        nodes[0] = node;
        return;
    }
    let (mut low, mut high) = ([f32::MAX; 3], [f32::MIN; 3]);
    for (p, _) in items.iter() {
        for k in 0..3 {
            low[k] = low[k].min(p[k]);
            high[k] = high[k].max(p[k]);
        }
    }
    let wide = sub(high, low);
    let axis = (0..3).fold(0, |best, k| if wide[k] > wide[best] { k } else { best });
    let half = leaves / 2 * LEAF;
    items.select_nth_unstable_by(half, |a, b| a.0[axis].total_cmp(&b.0[axis]));
    let (left_items, right_items) = items.split_at_mut(half);
    let (own, rest) = nodes.split_first_mut().expect("a slot for every box");
    let (left, right) = rest.split_at_mut(2 * (leaves / 2) - 1);
    let second = at + 1 + left.len() as u32;
    let many = left_items.len() > 4_000;
    let mut go_left = || build(left, left_items, first, at + 1, corners);
    let mut go_right = || build(right, right_items, first + half as u32, second, corners);
    if many {
        rayon::join(go_left, go_right);
    } else {
        go_left();
        go_right();
    }
    let (l, r) = (&rest[0], &rest[(second - at - 1) as usize]);
    let mut node = Node {
        low: std::array::from_fn(|k| l.low[k].min(r.low[k])),
        high: std::array::from_fn(|k| l.high[k].max(r.high[k])),
        first: second,
        area: l.area + r.area,
        faces: along(l.faces, r.faces, 1.0),
        ..Node::default()
    };
    let (a, b) = (l.area.max(1e-20), r.area.max(1e-20));
    node.middle = std::array::from_fn(|k| (l.middle[k] * a + r.middle[k] * b) / (a + b));
    node.reach = reach(&node);
    *own = node;
}

fn finish(node: &Node, weight: f32) -> V3 {
    if weight > 0.0 {
        node.middle.map(|n| n / weight)
    } else {
        std::array::from_fn(|k| (node.low[k] + node.high[k]) * 0.5)
    }
}

fn reach(node: &Node) -> f32 {
    let most: V3 =
        std::array::from_fn(|k| (node.middle[k] - node.low[k]).max(node.high[k] - node.middle[k]));
    dot(most, most) * AWAY * AWAY
}

fn to_box(node: &Node, p: V3) -> f32 {
    let d: V3 = std::array::from_fn(|k| (node.low[k] - p[k]).max(p[k] - node.high[k]).max(0.0));
    dot(d, d)
}

/// The place on a triangle nearest to `p` (after Ericson, Real-Time Collision Detection, 5.1.5).
fn on_triangle(p: V3, [a, b, c]: &[V3; 3]) -> V3 {
    let (ab, ac, ap) = (sub(*b, *a), sub(*c, *a), sub(p, *a));
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return *a;
    }
    let bp = sub(p, *b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return *b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return along(*a, ab, d1 / (d1 - d3));
    }
    let cp = sub(p, *c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return *c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return along(*a, ac, d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 >= d3 && d5 >= d6 {
        return along(*b, sub(*c, *b), (d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    let all = va + vb + vc;
    if all <= 0.0 {
        return *a; // a sliver without any area
    }
    along(along(*a, ab, vb / all), ac, vc / all)
}

impl Tree {
    pub fn new(corners: &[[V3; 3]]) -> Self {
        let mut items: Vec<(V3, u32)> = (corners.iter().enumerate())
            .map(|(i, [a, b, c])| {
                let middle = std::array::from_fn(|k| (a[k] + b[k] + c[k]) / 3.0);
                (middle, i as u32)
            })
            .collect();
        let leaves = items.len().div_ceil(LEAF).max(1);
        let mut nodes = vec![Node::default(); 2 * leaves - 1];
        build(&mut nodes, &mut items, 0, 0, corners);
        let from: Vec<u32> = items.into_iter().map(|(_, i)| i).collect();
        Self {
            nodes,
            corners: from.iter().map(|i| corners[*i as usize]).collect(),
            from,
        }
    }

    /// The nearest triangle, when one is nearer than `most`.
    pub fn nearest(&self, p: V3, most: f32) -> Option<Near> {
        let mut best = most * most;
        let mut found = None;
        let mut open = [(0_u32, 0.0_f32); 48];
        let mut held = 1;
        open[0] = (0, to_box(&self.nodes[0], p));
        while held > 0 {
            held -= 1;
            let (at, away) = open[held];
            if away >= best {
                continue;
            }
            let node = &self.nodes[at as usize];
            if node.count > 0 {
                for t in node.first..node.first + node.count {
                    let q = on_triangle(p, &self.corners[t as usize]);
                    let d = sub(p, q);
                    let away = dot(d, d);
                    if away < best {
                        best = away;
                        found = Some((t, q));
                    }
                }
                continue;
            }
            let (l, r) = (at + 1, node.first);
            let (a, b) = (
                to_box(&self.nodes[l as usize], p),
                to_box(&self.nodes[r as usize], p),
            );
            let (nearer, other) = if a < b {
                ((l, a), (r, b))
            } else {
                ((r, b), (l, a))
            };
            open[held] = other;
            open[held + 1] = nearer;
            held += 2;
        }
        found.map(|(triangle, at)| Near {
            far: best.sqrt(),
            triangle,
            at,
        })
    }

    /// How many times the surface goes around `p`: 1 inside a closed one, 0 outside, and in between
    /// where a scan has holes (Jacobson et al. 2013; far boxes as in Barill et al. 2018).
    pub fn around(&self, p: V3) -> f32 {
        let mut sum = 0.0;
        let mut open = [0_u32; 48];
        let mut held = 1;
        while held > 0 {
            held -= 1;
            let at = open[held];
            let node = &self.nodes[at as usize];
            let to = sub(node.middle, p);
            let away = dot(to, to);
            if away > node.reach {
                sum += dot(to, node.faces) / (away * away.sqrt());
            } else if node.count > 0 {
                for t in node.first..node.first + node.count {
                    let [a, b, c] = self.corners[t as usize].map(|q| sub(q, p));
                    let (la, lb, lc) = (long(a), long(b), long(c));
                    let up = dot(a, cross(b, c));
                    let down = la * lb * lc + dot(a, b) * lc + dot(b, c) * la + dot(c, a) * lb;
                    sum += 2.0 * up.atan2(down);
                }
            } else {
                open[held] = node.first;
                open[held + 1] = at + 1;
                held += 2;
            }
        }
        sum / (4.0 * std::f32::consts::PI)
    }
}
