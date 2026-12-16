//! Axis-aligned bounding boxes and edge-box utilities.
//!
//! Ports `engine/boxes.js` and bounding helpers from `engine/effectBounds.js`.

use serde::{Deserialize, Serialize};

use crate::matrix::{Affine2D, Point};

/// Axis-aligned bounding box in `{ x, y, width, height }` form.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct BoundingBox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Edge-form axis-aligned box `{ left, top, right, bottom }` matching `boxes.js`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RectEdges {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl BoundingBox {
    pub const ZERO: Self = Self {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
    };

    #[inline]
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    #[inline]
    pub fn right(self) -> f64 {
        self.x + self.width
    }

    #[inline]
    pub fn bottom(self) -> f64 {
        self.y + self.height
    }

    #[inline]
    pub fn center(self) -> Point {
        Point::new(self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    #[inline]
    pub fn is_empty(self) -> bool {
        self.width <= 0.0 && self.height <= 0.0
    }

    /// Computes the tightest bounding box enclosing `points`. Returns `None` if empty.
    pub fn from_points(points: &[Point]) -> Option<Self> {
        box_around(points).map(sized_box)
    }

    /// Returns the union of two bounding boxes.
    pub fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        Self::new(x, y, right - x, bottom - y)
    }

    /// Returns the union of a slice of bounding boxes, or `None` if empty.
    pub fn union_all(boxes: &[Self]) -> Option<Self> {
        let mut iter = boxes.iter().copied();
        let first = iter.next()?;
        Some(iter.fold(first, Self::union))
    }

    /// Expands the box uniformly on all four sides by `margin`.
    #[inline]
    pub fn expand(self, margin: f64) -> Self {
        self.expand_xy(margin, margin)
    }

    /// Expands the box horizontally by `dx` on each side and vertically by `dy` on each side.
    #[inline]
    pub fn expand_xy(self, dx: f64, dy: f64) -> Self {
        Self::new(
            self.x - dx,
            self.y - dy,
            (self.width + 2.0 * dx).max(0.0),
            (self.height + 2.0 * dy).max(0.0),
        )
    }

    /// Returns the 4 corners of this box transformed by `matrix` in clockwise order
    /// (top-left, top-right, bottom-right, bottom-left).
    pub fn quad_corners(self, matrix: Affine2D) -> [Point; 4] {
        [
            matrix.transform_point(self.x, self.y),
            matrix.transform_point(self.right(), self.y),
            matrix.transform_point(self.right(), self.bottom()),
            matrix.transform_point(self.x, self.bottom()),
        ]
    }

    /// Transforms all 4 corners by `matrix` and returns the enclosing axis-aligned bounding box.
    pub fn transform(self, matrix: Affine2D) -> Self {
        let corners = self.quad_corners(matrix);
        Self::from_points(&corners).unwrap_or(Self::ZERO)
    }

    /// Converts to edge representation `{ left, top, right, bottom }`.
    #[inline]
    pub fn to_edges(self) -> RectEdges {
        RectEdges {
            left: self.x,
            top: self.y,
            right: self.right(),
            bottom: self.bottom(),
        }
    }
}

/// Tightest edge box around `points`, matching `boxes.js` `boxAround`.
pub fn box_around(points: &[Point]) -> Option<RectEdges> {
    let first = points.first()?;
    let mut left = first.x;
    let mut top = first.y;
    let mut right = first.x;
    let mut bottom = first.y;
    for p in &points[1..] {
        if p.x < left {
            left = p.x;
        }
        if p.y < top {
            top = p.y;
        }
        if p.x > right {
            right = p.x;
        }
        if p.y > bottom {
            bottom = p.y;
        }
    }
    Some(RectEdges {
        left,
        top,
        right,
        bottom,
    })
}

/// Union of edge boxes, matching `boxes.js` `unionBox`.
pub fn union_box(boxes: &[RectEdges]) -> Option<RectEdges> {
    let first = boxes.first()?;
    let mut left = first.left;
    let mut top = first.top;
    let mut right = first.right;
    let mut bottom = first.bottom;
    for b in &boxes[1..] {
        left = left.min(b.left);
        top = top.min(b.top);
        right = right.max(b.right);
        bottom = bottom.max(b.bottom);
    }
    Some(RectEdges {
        left,
        top,
        right,
        bottom,
    })
}

/// Converts an edge box into `{ x, y, width, height }`, matching `boxes.js` `sizedBox`.
#[inline]
pub fn sized_box(edges: RectEdges) -> BoundingBox {
    BoundingBox::new(
        edges.left,
        edges.top,
        edges.right - edges.left,
        edges.bottom - edges.top,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_around_and_union() {
        assert!(box_around(&[]).is_none());
        let a = box_around(&[Point::new(10.0, 20.0), Point::new(30.0, 5.0)]).unwrap();
        assert_eq!(
            a,
            RectEdges {
                left: 10.0,
                top: 5.0,
                right: 30.0,
                bottom: 20.0
            }
        );
        let b = RectEdges {
            left: -5.0,
            top: 10.0,
            right: 15.0,
            bottom: 40.0,
        };
        let u = union_box(&[a, b]).unwrap();
        assert_eq!(sized_box(u), BoundingBox::new(-5.0, 5.0, 35.0, 35.0));
    }

    #[test]
    fn transform_rotates_box_corners() {
        let b = BoundingBox::new(0.0, 0.0, 100.0, 50.0);
        let rotated = b.transform(Affine2D::rotate_deg(90.0));
        assert!((rotated.x - (-50.0)).abs() < 1e-6);
        assert!((rotated.y - 0.0).abs() < 1e-6);
        assert!((rotated.width - 50.0).abs() < 1e-6);
        assert!((rotated.height - 100.0).abs() < 1e-6);
    }

    #[test]
    fn expand_grows_all_sides() {
        let b = BoundingBox::new(10.0, 20.0, 30.0, 40.0).expand(5.0);
        assert_eq!(b, BoundingBox::new(5.0, 15.0, 40.0, 50.0));
    }
}
