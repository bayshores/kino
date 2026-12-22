//! The marks of the permission rows, drawn with `PathBuilder` on a 24 x 24 grid.

use std::f32::consts::{PI, TAU};

use gpui::{Div, Hsla, PathBuilder, Pixels, Point, canvas, div, point, prelude::*, px};

/// The marks the permission rows use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Bell,
    Folder,
    Keyboard,
    Display,
    Cursor,
    Mic,
    Check,
}

/// `kind` at `size` px in `color`.
pub fn icon(kind: Icon, size: f32, color: Hsla) -> Div {
    div().size(px(size)).flex_shrink_0().child(
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let scale = size / 24.0;
                let origin = bounds.origin;
                let width = (1.5 * size / 18.0).clamp(1.4, 2.2);
                let mut pen = Pen {
                    origin,
                    scale,
                    stroke: PathBuilder::stroke(px(width)),
                    fill: PathBuilder::fill(),
                    fills: false,
                };
                draw(kind, &mut pen);
                if let Ok(path) = pen.stroke.build() {
                    window.paint_path(path, color);
                }
                if pen.fills
                    && let Ok(path) = pen.fill.build()
                {
                    window.paint_path(path, color);
                }
            },
        )
        .size_full(),
    )
}

/// Draws on the 24 x 24 grid: lines go to `stroke`, solid shapes to `fill`.
struct Pen {
    origin: Point<Pixels>,
    scale: f32,
    stroke: PathBuilder,
    fill: PathBuilder,
    fills: bool,
}

impl Pen {
    fn at(&self, x: f32, y: f32) -> Point<Pixels> {
        point(
            self.origin.x + px(x * self.scale),
            self.origin.y + px(y * self.scale),
        )
    }

    fn line(&mut self, points: &[(f32, f32)]) {
        let Some(&(x, y)) = points.first() else {
            return;
        };
        let start = self.at(x, y);
        self.stroke.move_to(start);
        for &(x, y) in &points[1..] {
            let next = self.at(x, y);
            self.stroke.line_to(next);
        }
    }

    fn closed(&mut self, points: &[(f32, f32)]) {
        self.line(points);
        self.stroke.close();
    }

    /// An arc around `(cx, cy)` from angle `a0` to `a1` (radians, clockwise on screen).
    fn arc(&mut self, cx: f32, cy: f32, r: f32, a0: f32, a1: f32) {
        let steps = (((a1 - a0).abs() / TAU) * 40.0).ceil().max(4.0) as usize;
        let start = self.at(cx + r * a0.cos(), cy + r * a0.sin());
        self.stroke.move_to(start);
        for i in 1..=steps {
            let a = a0 + (a1 - a0) * i as f32 / steps as f32;
            let next = self.at(cx + r * a.cos(), cy + r * a.sin());
            self.stroke.line_to(next);
        }
    }

    fn dot(&mut self, cx: f32, cy: f32, r: f32) {
        self.fills = true;
        let steps = 20;
        let start = self.at(cx + r, cy);
        self.fill.move_to(start);
        for i in 1..=steps {
            let a = TAU * i as f32 / steps as f32;
            let next = self.at(cx + r * a.cos(), cy + r * a.sin());
            self.fill.line_to(next);
        }
        self.fill.close();
    }

    fn rounded(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32) {
        let r = r.min(w / 2.0).min(h / 2.0);
        let mut points = Vec::with_capacity(28);
        for (cx, cy, a0) in [
            (x + w - r, y + r, -PI / 2.0),
            (x + w - r, y + h - r, 0.0),
            (x + r, y + h - r, PI / 2.0),
            (x + r, y + r, PI),
        ] {
            for i in 0..=6 {
                let a = a0 + (PI / 2.0) * i as f32 / 6.0;
                points.push((cx + r * a.cos(), cy + r * a.sin()));
            }
        }
        self.closed(&points);
    }
}

fn draw(kind: Icon, pen: &mut Pen) {
    match kind {
        Icon::Bell => {
            let pts: Vec<(f32, f32)> = {
                let mut p = vec![(5.0, 16.6)];
                p.push((6.4, 15.0));
                p.push((6.6, 10.6));
                for i in 0..=16 {
                    let a = PI + PI * i as f32 / 16.0;
                    p.push((12.0 + 5.4 * a.cos(), 10.6 + 5.6 * a.sin()));
                }
                p.push((17.6, 15.0));
                p.push((19.0, 16.6));
                p
            };
            pen.closed(&pts);
            pen.line(&[(10.0, 19.4), (14.0, 19.4)]);
        }
        Icon::Folder => {
            pen.closed(&[
                (3.5, 6.6),
                (3.8, 5.4),
                (5.0, 4.8),
                (9.2, 4.8),
                (11.0, 7.0),
                (19.0, 7.0),
                (20.2, 7.6),
                (20.5, 8.8),
                (20.5, 17.8),
                (20.0, 18.9),
                (18.8, 19.4),
                (5.2, 19.4),
                (4.0, 18.9),
                (3.5, 17.8),
            ]);
            pen.line(&[(3.5, 10.0), (20.5, 10.0)]);
        }
        Icon::Keyboard => {
            pen.rounded(2.5, 6.0, 19.0, 12.0, 2.4);
            for (x, y) in [
                (6.5, 9.6),
                (10.0, 9.6),
                (13.5, 9.6),
                (17.0, 9.6),
                (6.5, 12.4),
                (17.0, 12.4),
            ] {
                pen.dot(x, y, 0.95);
            }
            pen.line(&[(9.0, 14.8), (15.0, 14.8)]);
        }
        Icon::Display => {
            pen.rounded(2.8, 4.2, 18.4, 12.4, 2.2);
            pen.line(&[(9.0, 20.0), (15.0, 20.0)]);
            pen.line(&[(12.0, 16.6), (12.0, 20.0)]);
        }
        Icon::Cursor => {
            pen.closed(&[
                (5.8, 3.6),
                (5.8, 18.2),
                (9.8, 14.6),
                (13.0, 20.4),
                (15.4, 19.2),
                (12.4, 13.4),
                (17.8, 13.4),
            ]);
        }
        Icon::Mic => {
            pen.rounded(8.8, 3.2, 6.4, 10.6, 3.2);
            pen.arc(12.0, 11.4, 6.0, 0.0, PI);
            pen.line(&[(12.0, 17.4), (12.0, 20.6)]);
            pen.line(&[(8.8, 20.6), (15.2, 20.6)]);
        }
        Icon::Check => {
            pen.line(&[(5.2, 12.4), (9.8, 17.0), (18.8, 7.4)]);
        }
    }
}
