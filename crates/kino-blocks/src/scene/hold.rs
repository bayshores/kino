//! Hold motion: a recipe never sits still while it is read. Once every part has landed, the
//! group moves slowly until it leaves: a small push in or out, and a drift, or a parallax drift
//! where nearer parts travel further. It eases in and out and never loops.
//!
//! It moves its fastest layer just fast enough to be seen (`check`'s held_static measure) and
//! keeps each text in the safe area. The seed picks the kind, the direction and the push.
use super::build::{Seeded, animation, is_text};
use super::style::{Frame, type_floor};
use super::values::{Fields, Object, round, whole};
use crate::formats::safe_area;
use kino_anim::cubic_bezier_at;
use serde_json::json;

/// The shortest hold that gets motion: the entrance and the exit cover shorter ones.
pub const HOLD_MIN: f64 = 1.2;
const SETTLE: f64 = 0.1;
// Short holds ease fully; long ones keep a little speed at their ends, so those stay short.
const EASE: [f64; 4] = [0.37, 0.0, 0.63, 1.0];
const LONG_EASE: [f64; 4] = [0.3, 0.1, 0.7, 0.9];
// The longest quiet stretch, in seconds, left at either end of the hold.
const QUIET: f64 = 0.9;
// A little more than the least, so rounding never undercuts it.
const MARGIN: f64 = 1.15;
// Rounded as the original has it, so the same seed gives the same drift.
#[allow(clippy::approx_constant)]
const DIAGONAL: f64 = 0.7071;
type Way = (f64, f64);
const DIRECTIONS: [Way; 8] = [
    (1.0, 0.0),
    (-1.0, 0.0),
    (0.0, 1.0),
    (0.0, -1.0),
    (DIAGONAL, DIAGONAL),
    (-DIAGONAL, DIAGONAL),
    (DIAGONAL, -DIAGONAL),
    (-DIAGONAL, -DIAGONAL),
];
const READ_ROLES: [&str; 8] = [
    "headline", "subhead", "body", "caption", "cta", "label", "logo", "hero",
];

/// A box by its edges.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Edges {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl Edges {
    pub fn of(layer: &Object) -> Self {
        let (x, y) = (layer.number("x"), layer.number("y"));
        Self {
            x0: x,
            y0: y,
            x1: x + layer.number("width"),
            y1: y + layer.number("height"),
        }
    }

    /// The box of this size about a center.
    pub fn about(cx: f64, cy: f64, width: f64, height: f64) -> Self {
        Self {
            x0: cx - width / 2.0,
            y0: cy - height / 2.0,
            x1: cx + width / 2.0,
            y1: cy + height / 2.0,
        }
    }

    fn around(boxes: impl Iterator<Item = Edges>) -> Self {
        let empty = Self {
            x0: f64::INFINITY,
            y0: f64::INFINITY,
            x1: f64::NEG_INFINITY,
            y1: f64::NEG_INFINITY,
        };
        boxes.fold(empty, |all, one| Self {
            x0: all.x0.min(one.x0),
            y0: all.y0.min(one.y0),
            x1: all.x1.max(one.x1),
            y1: all.y1.max(one.y1),
        })
    }

    fn meets_across(self, other: Self) -> bool {
        self.x0 < other.x1 && other.x0 < self.x1
    }
    fn meets_down(self, other: Self) -> bool {
        self.y0 < other.y1 && other.y0 < self.y1
    }
    fn meets(self, other: Self) -> bool {
        self.meets_across(other) && self.meets_down(other)
    }
    fn inside(self, area: Self) -> bool {
        self.x0 >= area.x0 - 0.5
            && self.y0 >= area.y0 - 0.5
            && self.x1 <= area.x1 + 0.5
            && self.y1 <= area.y1 + 0.5
    }
    fn center(self) -> (f64, f64) {
        ((self.x0 + self.x1) / 2.0, (self.y0 + self.y1) / 2.0)
    }
    /// The longest way any edge travels to `end`.
    fn travel(self, end: Self) -> f64 {
        (self.x0 - end.x0)
            .abs()
            .max((self.y0 - end.y0).abs())
            .max((self.x1 - end.x1).abs())
            .max((self.y1 - end.y1).abs())
    }
}

/// A layer's hold: the animation, and where it ends (its exit starts from there).
#[derive(Debug, Clone)]
pub struct Hold {
    pub animation: Object,
    pub dx: f64,
    pub dy: f64,
    /// How much larger a screen push leaves the layer.
    pub scale: Option<f64>,
}

/// How far the fastest edge must move, in multiples of what `check` can see over the hold, so
/// that no quiet stretch of the eased hold is longer than `QUIET`. The speed is measured over
/// half a second at 30 samples a second.
fn travel_factor(length: f64, easing: [f64; 4]) -> f64 {
    const LAG: usize = 15;
    let count = whole(length * 30.0).max(2.0) as usize;
    let progress: Vec<f64> = (0..=count)
        .map(|index| curve_at(easing, index as f64 / count as f64))
        .collect();
    let rates: Vec<f64> = progress
        .iter()
        .enumerate()
        .map(|(index, value)| (value - progress[index.saturating_sub(LAG)]) * 2.0)
        .collect();
    let mut factor = 0.1;
    while factor < 10.0 {
        let (mut run, mut worst) = (0, 0);
        for rate in &rates {
            run = if rate * factor * length < 1.0 {
                run + 1
            } else {
                0
            };
            worst = worst.max(run);
        }
        if f64::from(worst) / 30.0 <= QUIET {
            return factor * MARGIN;
        }
        factor += 0.05;
    }
    10.0
}

fn curve_at(curve: [f64; 4], time: f64) -> f64 {
    if time <= 0.0 {
        0.0
    } else if time >= 1.0 {
        1.0
    } else {
        cubic_bezier_at(curve, time)
    }
}

/// Layers whose boxes touch belong together (a text on its card).
struct Cluster {
    layers: Vec<usize>,
    edges: Edges,
}

fn clusters_of(boxes: &[Edges]) -> Vec<Cluster> {
    let mut clusters: Vec<Vec<usize>> = Vec::new();
    for (index, edges) in boxes.iter().enumerate() {
        let (joined, apart): (Vec<_>, Vec<_>) = clusters
            .into_iter()
            .partition(|cluster| cluster.iter().any(|other| edges.meets(boxes[*other])));
        clusters = apart;
        let mut merged = vec![index];
        merged.extend(joined.into_iter().flatten());
        clusters.push(merged);
    }
    clusters
        .into_iter()
        .map(|layers| Cluster {
            edges: Edges::around(layers.iter().map(|index| boxes[*index])),
            layers,
        })
        .collect()
}

/// The group being held, and what it may do.
struct Group<'a> {
    layers: &'a [&'a Object],
    boxes: Vec<Edges>,
    frame: Frame,
    safe: Edges,
    center: (f64, f64),
    /// How far each layer travels, next to the nearest one.
    depth: Vec<f64>,
    /// How much the group grows (or, below zero, pulls back).
    push: f64,
    diagonal: f64,
    /// Travel that shows, in parts of the diagonal for the whole hold.
    reach: f64,
}

struct Drift {
    direction: (f64, f64),
    distance: f64,
    visible: bool,
}

impl Group<'_> {
    /// Where a layer ends after the push and a drift of `distance`.
    fn end_box(&self, index: usize, (ux, uy): (f64, f64), distance: f64) -> Edges {
        let scale = 1.0 + self.push;
        let layer = self.layers[index];
        let (width, height) = (layer.number("width"), layer.number("height"));
        let drift = distance * self.depth[index];
        let cx =
            self.center.0 + (layer.number("x") + width / 2.0 - self.center.0) * scale + ux * drift;
        let cy =
            self.center.1 + (layer.number("y") + height / 2.0 - self.center.1) * scale + uy * drift;
        Edges::about(cx, cy, width * scale, height * scale)
    }

    /// True when no layer leaves the area it started in (texts the safe area, the rest the frame).
    fn allowed(&self, direction: (f64, f64), distance: f64) -> bool {
        let whole_frame = Edges {
            x0: 0.0,
            y0: 0.0,
            x1: self.frame.width,
            y1: self.frame.height,
        };
        (0..self.layers.len()).all(|index| {
            let layer = self.layers[index];
            let start = self.boxes[index];
            let end = self.end_box(index, direction, distance);
            let near = |a: f64, b: f64| (a - b).abs() <= 0.5;
            // A picture flush with a frame edge stays flush with it.
            let flush_x = near(start.x0, 0.0) || near(start.x1, self.frame.width);
            let flush_y = near(start.y0, 0.0) || near(start.y1, self.frame.height);
            if flush_x && !(near(end.x0, start.x0) && near(end.x1, start.x1)) {
                return false;
            }
            if flush_y && !(near(end.y0, start.y0) && near(end.y1, start.y1)) {
                return false;
            }
            let read = is_text(layer) || READ_ROLES.contains(&layer.string("role"));
            if read && start.inside(self.safe) {
                // 1 px inside, so the rounded numbers saved never cross it.
                end.inside(Edges {
                    x0: self.safe.x0 + 1.0,
                    y0: self.safe.y0 + 1.0,
                    x1: self.safe.x1 - 1.0,
                    y1: self.safe.y1 - 1.0,
                })
            } else {
                !start.inside(whole_frame) || end.inside(whole_frame)
            }
        })
    }

    /// True when some layer's edge travels fast enough to read as motion.
    fn visible(&self, direction: (f64, f64), distance: f64) -> bool {
        let frame_area = self.frame.width * self.frame.height;
        (0..self.layers.len()).any(|index| {
            let layer = self.layers[index];
            let travel = self.boxes[index].travel(self.end_box(index, direction, distance));
            // A text is judged by its letters, which fill less than its box.
            let share = layer.number("width") * layer.number("height") / frame_area;
            let least = if !is_text(layer) && share >= 0.3 {
                0.004
            } else {
                0.01
            };
            travel >= self.reach * least * self.diagonal
        })
    }

    fn can_stay(&self) -> bool {
        DIRECTIONS.iter().any(|way| self.allowed(*way, 0.0))
    }

    /// Tries `ways` in a seeded order: the first that moves enough in its room wins, else the one
    /// that gets furthest.
    fn search(&self, ways: &[(f64, f64)], rng: &mut Seeded) -> Option<Drift> {
        let mut order = ways.to_vec();
        for index in (1..order.len()).rev() {
            let other = (rng.roll() * (index + 1) as f64) as usize;
            order.swap(index, other);
        }
        let step = whole(self.diagonal * 0.002).max(2.0);
        let mut best: Option<Drift> = None;
        for direction in order {
            if !self.allowed(direction, 0.0) {
                continue;
            }
            let mut distance = 0.0;
            while !self.visible(direction, distance)
                && self.allowed(direction, distance + step)
                && distance < self.diagonal * 0.2
            {
                distance += step;
            }
            let found = Drift {
                direction,
                distance,
                visible: self.visible(direction, distance),
            };
            if found.visible {
                return Some(found);
            }
            if best.as_ref().is_none_or(|best| distance > best.distance) {
                best = Some(found);
            }
        }
        best
    }
}

/// The hold of each layer (placed already) from `from` to `to` seconds, in the layers' order.
/// Empty when the hold is too short or motion is reduced.
pub fn hold_motion(
    layers: &[&Object],
    frame: Frame,
    from: f64,
    to: f64,
    seed: f64,
    reduced: bool,
) -> Vec<Hold> {
    // It starts a moment after the last part lands, so it reads as settling, then drifting.
    let from = round(from + SETTLE);
    let length = round(to - from);
    if reduced || length < HOLD_MIN || layers.is_empty() {
        return Vec::new();
    }
    let mut rng = Seeded::new(seed * 7919.0 + 17.0);
    let kind = rng.pick(&["drift", "drift-out", "parallax"]);
    let sign = if kind == "drift-out" { -1.0 } else { 1.0 };
    let mut push = round(sign * rng.between(0.02, 0.04));
    // A push that would grow a text past the headline size changes how it reads: pull back.
    let headline = type_floor(frame).headline;
    let crosses = |layer: &&Object| {
        let size = layer.number("fontSize");
        is_text(layer) && size < headline && size * (1.0 + push) >= headline - 0.5
    };
    if push > 0.0 && layers.iter().any(crosses) {
        push = -push;
    }
    let boxes: Vec<Edges> = layers.iter().map(|layer| Edges::of(layer)).collect();
    let clusters = clusters_of(&boxes);
    let size = |cluster: &Cluster| {
        let edges = cluster.edges;
        (edges.x1 - edges.x0) * (edges.y1 - edges.y0)
    };
    // Parallax: the largest cluster is nearest, the others travel 60% as far. Only along an axis
    // where no two clusters sit side by side, so the gaps between them never close.
    let apart = |meets: fn(Edges, Edges) -> bool| {
        clusters.iter().enumerate().all(|(index, one)| {
            clusters[index + 1..]
                .iter()
                .all(|other| !meets(one.edges, other.edges))
        })
    };
    let axis: Option<fn(&Way) -> bool> = if kind != "parallax" || clusters.len() < 2 {
        None
    } else if apart(Edges::meets_down) {
        Some(|way| way.1 == 0.0)
    } else if apart(Edges::meets_across) {
        Some(|way| way.0 == 0.0)
    } else {
        None
    };
    let mut nearest = &clusters[0];
    for cluster in &clusters {
        if size(cluster) > size(nearest) {
            nearest = cluster;
        }
    }
    let depth = (0..layers.len())
        .map(|index| {
            if axis.is_none() || nearest.layers.contains(&index) {
                1.0
            } else {
                0.6
            }
        })
        .collect();
    let mut ways: Vec<(f64, f64)> = DIRECTIONS
        .into_iter()
        .filter(|way| axis.is_none_or(|along| along(way)))
        .collect();
    let easing = if length > 3.0 { LONG_EASE } else { EASE };
    let safe = safe_area(frame.width, frame.height);
    let mut group = Group {
        layers,
        frame,
        safe: Edges {
            x0: safe.x,
            y0: safe.y,
            x1: safe.x + safe.width,
            y1: safe.y + safe.height,
        },
        center: Edges::around(boxes.iter().copied()).center(),
        boxes,
        depth,
        push,
        diagonal: frame.width.hypot(frame.height),
        reach: travel_factor(length, easing) * length,
    };
    // A group that fills its room cannot grow: it pulls back instead, or only drifts.
    if !group.can_stay() {
        group.push = -group.push;
    }
    if !group.can_stay() {
        group.push = 0.0;
    }
    let shows = |drift: &Option<Drift>| drift.as_ref().is_some_and(|drift| drift.visible);
    let mut chosen = group.search(&ways, &mut rng);
    if !shows(&chosen) && axis.is_some() {
        // A parallax with no room on its axis becomes a plain drift.
        group.depth.fill(1.0);
        ways = DIRECTIONS.to_vec();
        chosen = group.search(&ways, &mut rng).or(chosen);
    }
    // A group that fills the safe area has no room to drift: it pulls back further.
    for more in [0.045, 0.06] {
        if shows(&chosen) {
            break;
        }
        let kept = std::mem::replace(&mut group.push, -more);
        let found = group.search(&ways, &mut rng);
        if shows(&found) {
            chosen = found;
        } else {
            group.push = kept;
        }
    }
    let Some(drift) = chosen else {
        return Vec::new();
    };
    (0..layers.len())
        .map(|index| {
            let (cx, cy) = group
                .end_box(index, drift.direction, drift.distance)
                .center();
            let (x, y) = group.boxes[index].center();
            let (dx, dy) = (whole(cx - x), whole(cy - y));
            let moved = held_move(
                "Hold",
                layers[index],
                from,
                length,
                easing,
                dx,
                dy,
                1.0 + group.push,
            );
            Hold {
                animation: moved,
                dx,
                dy,
                scale: None,
            }
        })
        .collect()
}

// A move of a layer by (dx, dy) while its size changes by `scale`.
#[allow(clippy::too_many_arguments)]
fn held_move(
    name: &str,
    layer: &Object,
    start: f64,
    length: f64,
    easing: [f64; 4],
    dx: f64,
    dy: f64,
    scale: f64,
) -> Object {
    let (x, y) = (layer.number("x"), layer.number("y"));
    let (across, down) = (layer.number("scaleX"), layer.number("scaleY"));
    animation(
        name,
        "custom",
        start,
        length,
        json!(easing),
        json!({"x": x, "y": y, "scaleX": across, "scaleY": down}),
        json!({"x": x + dx, "y": y + dy, "scaleX": round(across * scale), "scaleY": round(down * scale)}),
    )
}

// A screenshot pushes in further than a group's hold: a small push on an app screen reads as a
// frozen slide.
const SCREEN_PUSH: f64 = 1.18;
const SCREEN_LEAST: f64 = 1.06;
const SCREEN_EASE: [f64; 4] = [0.33, 0.0, 0.25, 1.0];

/// What a screen push must respect.
#[derive(Debug, Clone, Default)]
pub struct ScreenRoom {
    /// The words beside the picture: never newly covered.
    pub keep: Vec<Edges>,
    /// The box the picture stays in (the card it sits on).
    pub room: Option<Edges>,
    /// The group's drift, added to the push.
    pub shift: (f64, f64),
}

/// The center of a region ([x, y, width, height] in percent of the picture) on the frame.
pub fn region_center(layer: &Object, [x, y, w, h]: [f64; 4]) -> (f64, f64) {
    (
        layer.number("x") + layer.number("width") * (x + w / 2.0) / 100.0,
        layer.number("y") + layer.number("height") * (y + h / 2.0) / 100.0,
    )
}

/// The slow push into a screenshot's region: the picture grows by up to 18% about the region's
/// center. None under reduced motion, for a short hold, or when it cannot grow 6%.
pub fn screen_push(
    layer: &Object,
    region: [f64; 4],
    from: f64,
    to: f64,
    limits: &ScreenRoom,
    reduced: bool,
) -> Option<Hold> {
    let length = round(to - from);
    if reduced || length < HOLD_MIN {
        return None;
    }
    let point = region_center(layer, region);
    let start = Edges::of(layer);
    let (width, height) = (layer.number("width"), layer.number("height"));
    let center = (
        layer.number("x") + width / 2.0,
        layer.number("y") + height / 2.0,
    );
    let box_at = |scale: f64| {
        Edges::about(
            point.0 + (center.0 - point.0) * scale,
            point.1 + (center.1 - point.1) * scale,
            width * scale,
            height * scale,
        )
    };
    let (sx, sy) = limits.shift;
    let fits = |scale: f64| {
        let edges = box_at(scale);
        let moved = Edges {
            x0: edges.x0 + sx,
            y0: edges.y0 + sy,
            x1: edges.x1 + sx,
            y1: edges.y1 + sy,
        };
        limits.room.is_none_or(|room| moved.inside(room))
            && limits
                .keep
                .iter()
                .all(|words| start.meets(*words) || !edges.meets(*words))
    };
    let mut scale = SCREEN_PUSH;
    while scale > SCREEN_LEAST && !fits(scale) {
        scale = round(scale - 0.01);
    }
    if !fits(scale) {
        return None;
    }
    let (cx, cy) = box_at(scale).center();
    let (dx, dy) = (whole(cx - center.0 + sx), whole(cy - center.1 + sy));
    Some(Hold {
        animation: held_move(
            "Screen push",
            layer,
            from,
            length,
            SCREEN_EASE,
            dx,
            dy,
            scale,
        ),
        dx,
        dy,
        scale: Some(scale),
    })
}
