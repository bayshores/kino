//! The Settings page's own marks, drawn with `PathBuilder` on a 24 x 24 grid, and the agent app
//! logos (LobeHub Icons, MIT, see `assets/agents/CREDITS.md`) rasterized once and kept.

use std::f32::consts::{PI, TAU};
use std::sync::{Arc, OnceLock};

use gpui::{
    Div, Hsla, ObjectFit, PathBuilder, Pixels, Point, RenderImage, SvgRenderer, canvas, div, img,
    point, prelude::*, px,
};

use crate::theme::hex;

/// The marks the Settings tiles and panels use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Moon,
    Sun,
    Palette,
    Contrast,
    Terminal,
    Clapper,
    PauseCircle,
    Storyboard,
    Scissors,
    Wave,
    Bell,
    Gauge,
    Leaf,
    Scales,
    Bolt,
    Folder,
    Refresh,
    Keyboard,
    Motion,
    Display,
    Cursor,
    Mic,
    Check,
}

/// `kind` at `size` px in `color`.
pub fn icon(kind: Icon, size: f32, color: Hsla) -> Div {
    icon_turned(kind, size, color, 0.0)
}

/// `kind` with one moving part set by `turn`: Refresh and Sun turn by `turn` of a full circle,
/// Bell swings by `turn` radians, Gauge's needle points `turn` (0 to 1) of the way round, and
/// Motion closes from an open ring (0) to a dot (1). Other marks ignore it.
pub fn icon_turned(kind: Icon, size: f32, color: Hsla, turn: f32) -> Div {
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
                    turn: 0.0,
                    stroke: PathBuilder::stroke(px(width)),
                    fill: PathBuilder::fill(),
                    fills: false,
                };
                draw(kind, turn, &mut pen);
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

/// Draws on the 24 x 24 grid: lines go to `stroke`, solid shapes to `fill`. `turn` rotates every
/// point after it is set (radians, around the middle).
struct Pen {
    origin: Point<Pixels>,
    scale: f32,
    turn: f32,
    stroke: PathBuilder,
    fill: PathBuilder,
    fills: bool,
}

impl Pen {
    fn at(&self, x: f32, y: f32) -> Point<Pixels> {
        self.at_around(x, y, 12.0, 12.0)
    }

    fn at_around(&self, x: f32, y: f32, cx: f32, cy: f32) -> Point<Pixels> {
        let (s, c) = self.turn.sin_cos();
        let (dx, dy) = (x - cx, y - cy);
        let (x, y) = (cx + dx * c - dy * s, cy + dx * s + dy * c);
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

    fn circle(&mut self, cx: f32, cy: f32, r: f32) {
        self.arc(cx, cy, r, 0.0, TAU);
        self.stroke.close();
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

    fn solid(&mut self, points: &[(f32, f32)]) {
        self.fills = true;
        let Some(&(x, y)) = points.first() else {
            return;
        };
        let start = self.at(x, y);
        self.fill.move_to(start);
        for &(x, y) in &points[1..] {
            let next = self.at(x, y);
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

fn draw(kind: Icon, turn: f32, pen: &mut Pen) {
    match kind {
        Icon::Moon => {
            // A crescent: three quarters of a circle from the right tip round to the top tip,
            // then a smaller arc back through the middle, bulging toward the lower left.
            let mut points = Vec::new();
            for i in 0..=36 {
                let a = 1.5 * PI * i as f32 / 36.0;
                points.push((12.0 + 8.6 * a.cos(), 12.4 + 8.6 * a.sin()));
            }
            let (ic, ir) = ((16.3, 8.1), 8.6 * std::f32::consts::FRAC_1_SQRT_2);
            for i in 1..20 {
                let a = 1.25 * PI - PI * i as f32 / 20.0;
                points.push((ic.0 + ir * a.cos(), ic.1 + ir * a.sin()));
            }
            pen.closed(&points);
        }
        Icon::Sun => {
            pen.circle(12.0, 12.0, 4.0);
            pen.turn = turn * TAU;
            for i in 0..8 {
                let a = i as f32 * PI / 4.0;
                let (s, c) = a.sin_cos();
                pen.line(&[
                    (12.0 + 6.6 * c, 12.0 + 6.6 * s),
                    (12.0 + 9.0 * c, 12.0 + 9.0 * s),
                ]);
            }
        }
        Icon::Palette => {
            // A round palette with a thumb notch on the right.
            pen.arc(12.0, 12.0, 8.6, 0.55, 0.55 + 1.72 * PI);
            let notch = pen.at(16.4, 13.4);
            pen.stroke.line_to(notch);
            pen.stroke.close();
            pen.dot(8.0, 10.0, 1.3);
            pen.dot(11.6, 7.2, 1.3);
            pen.dot(15.4, 8.8, 1.3);
            pen.dot(8.6, 14.4, 1.3);
        }
        Icon::Contrast => {
            pen.circle(12.0, 12.0, 8.4);
            let mut half = vec![(12.0, 3.6)];
            for i in 0..=20 {
                let a = -PI / 2.0 + PI * i as f32 / 20.0;
                half.push((12.0 + 8.4 * a.cos(), 12.0 + 8.4 * a.sin()));
            }
            pen.solid(&half);
        }
        Icon::Terminal => {
            pen.rounded(3.0, 4.5, 18.0, 15.0, 3.0);
            pen.line(&[(7.0, 9.5), (10.0, 12.0), (7.0, 14.5)]);
            pen.line(&[(12.0, 15.0), (16.5, 15.0)]);
        }
        Icon::Clapper => {
            pen.rounded(3.5, 8.5, 17.0, 11.5, 2.2);
            pen.closed(&[(3.5, 8.5), (4.6, 4.4), (20.6, 4.4), (20.5, 8.5)]);
            pen.line(&[(8.2, 4.4), (7.0, 8.5)]);
            pen.line(&[(12.6, 4.4), (11.4, 8.5)]);
            pen.line(&[(17.0, 4.4), (15.8, 8.5)]);
        }
        Icon::PauseCircle => {
            pen.circle(12.0, 12.0, 8.6);
            pen.line(&[(10.0, 9.0), (10.0, 15.0)]);
            pen.line(&[(14.0, 9.0), (14.0, 15.0)]);
        }
        Icon::Storyboard => {
            pen.rounded(3.5, 4.5, 17.0, 15.0, 2.4);
            pen.line(&[(3.5, 11.0), (20.5, 11.0)]);
            pen.line(&[(12.0, 11.0), (12.0, 19.5)]);
        }
        Icon::Scissors => {
            pen.circle(6.6, 17.0, 2.8);
            pen.circle(17.4, 17.0, 2.8);
            pen.line(&[(8.6, 15.0), (18.0, 4.0)]);
            pen.line(&[(15.4, 15.0), (6.0, 4.0)]);
        }
        Icon::Wave => {
            for (x, h) in [
                (4.0, 3.0),
                (7.2, 7.0),
                (10.4, 12.0),
                (13.6, 16.0),
                (16.8, 9.0),
                (20.0, 4.0),
            ] {
                pen.line(&[(x, 12.0 - h / 2.0), (x, 12.0 + h / 2.0)]);
            }
        }
        Icon::Bell => {
            // The bell swings from the top of its dome.
            pen.turn = turn;
            let pivot = (12.0, 3.4);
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
            let mapped: Vec<Point<Pixels>> = pts
                .iter()
                .map(|&(x, y)| pen.at_around(x, y, pivot.0, pivot.1))
                .collect();
            pen.stroke.move_to(mapped[0]);
            for p in &mapped[1..] {
                pen.stroke.line_to(*p);
            }
            pen.stroke.close();
            let a = pen.at_around(10.0, 19.4, pivot.0, pivot.1);
            let b = pen.at_around(14.0, 19.4, pivot.0, pivot.1);
            pen.stroke.move_to(a);
            pen.stroke.line_to(b);
        }
        Icon::Gauge => {
            pen.arc(12.0, 14.0, 8.4, PI * 0.9, PI * 2.1);
            let a = PI * (1.0 + 0.15 + turn.clamp(0.0, 1.0) * 0.7);
            pen.line(&[(12.0, 14.0), (12.0 + 6.0 * a.cos(), 14.0 + 6.0 * a.sin())]);
            pen.dot(12.0, 14.0, 1.6);
        }
        Icon::Leaf => {
            let mut p = Vec::new();
            for i in 0..=14 {
                let t = i as f32 / 14.0;
                let (x, y) = (5.0 + 14.0 * t, 19.0 - 14.0 * t);
                let bulge = (t * PI).sin() * 4.8;
                p.push((x - bulge, y - bulge));
            }
            for i in (0..=14).rev() {
                let t = i as f32 / 14.0;
                let (x, y) = (5.0 + 14.0 * t, 19.0 - 14.0 * t);
                let bulge = (t * PI).sin() * 3.2;
                p.push((x + bulge, y + bulge));
            }
            pen.closed(&p);
            pen.line(&[(4.0, 20.0), (13.0, 11.0)]);
        }
        Icon::Scales => {
            pen.line(&[(12.0, 4.0), (12.0, 19.0)]);
            pen.line(&[(8.0, 19.5), (16.0, 19.5)]);
            pen.line(&[(5.0, 7.0), (19.0, 7.0)]);
            pen.line(&[(5.0, 7.0), (2.6, 13.0)]);
            pen.line(&[(5.0, 7.0), (7.4, 13.0)]);
            pen.arc(5.0, 13.0, 2.4, 0.0, PI);
            pen.line(&[(19.0, 7.0), (16.6, 13.0)]);
            pen.line(&[(19.0, 7.0), (21.4, 13.0)]);
            pen.arc(19.0, 13.0, 2.4, 0.0, PI);
        }
        Icon::Bolt => {
            pen.closed(&[
                (13.4, 2.8),
                (5.4, 13.4),
                (11.4, 13.4),
                (10.4, 21.2),
                (18.6, 10.4),
                (12.6, 10.4),
            ]);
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
        Icon::Refresh => {
            pen.turn = turn * TAU;
            pen.arc(12.0, 12.0, 7.6, -PI * 0.35, PI * 1.35);
            let a = -PI * 0.35;
            let tip = (12.0 + 7.6 * a.cos(), 12.0 + 7.6 * a.sin());
            pen.line(&[(tip.0 - 4.2, tip.1 - 0.6), tip, (tip.0 + 0.4, tip.1 + 4.2)]);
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
        Icon::Motion => {
            // An open ring that closes to a dot as `turn` goes from 0 to 1.
            let t = turn.clamp(0.0, 1.0);
            let r = 6.0 * (1.0 - t) + 3.2 * t;
            if t < 0.98 {
                let gap = (1.0 - t) * 0.6 * PI;
                pen.arc(12.0, 12.0, r, -PI / 2.0 + gap, 1.5 * PI);
            }
            if t > 0.02 {
                pen.dot(12.0, 12.0, 3.4 * t);
            }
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

/// The agent apps with a logo, by their label in Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentLogo {
    Claude,
    Codex,
    Antigravity,
    Cursor,
}

impl AgentLogo {
    fn svg(self) -> &'static [u8] {
        match self {
            Self::Claude => include_bytes!("../assets/agents/claude.svg"),
            Self::Codex => include_bytes!("../assets/agents/codex.svg"),
            Self::Antigravity => include_bytes!("../assets/agents/antigravity.svg"),
            Self::Cursor => include_bytes!("../assets/agents/cursor.svg"),
        }
    }

    /// The badge color behind the mark: each app's own color.
    pub fn badge(self) -> Hsla {
        match self {
            Self::Claude => hex(0xd97757),
            Self::Codex => hex(0x10a37f),
            Self::Antigravity => hex(0xffffff),
            Self::Cursor => hex(0x0b0b0c),
        }
    }

    fn slot(self) -> &'static OnceLock<Option<Arc<RenderImage>>> {
        static CLAUDE: OnceLock<Option<Arc<RenderImage>>> = OnceLock::new();
        static CODEX: OnceLock<Option<Arc<RenderImage>>> = OnceLock::new();
        static ANTIGRAVITY: OnceLock<Option<Arc<RenderImage>>> = OnceLock::new();
        static CURSOR: OnceLock<Option<Arc<RenderImage>>> = OnceLock::new();
        match self {
            Self::Claude => &CLAUDE,
            Self::Codex => &CODEX,
            Self::Antigravity => &ANTIGRAVITY,
            Self::Cursor => &CURSOR,
        }
    }

    /// The logo as an image, rasterized at 96 px the first time it is asked for.
    pub fn image(self) -> Option<Arc<RenderImage>> {
        self.slot()
            .get_or_init(|| {
                SvgRenderer::new(Arc::new(()))
                    .render_single_frame(self.svg(), 2.0)
                    .ok()
            })
            .clone()
    }
}

/// The logo on its badge, `size` px square.
pub fn agent_logo_badge(logo: AgentLogo, size: f32) -> Div {
    let mark = size * 0.6;
    let mut badge = div()
        .size(px(size))
        .flex_shrink_0()
        .rounded(px(size * 0.27))
        .bg(logo.badge())
        .flex()
        .items_center()
        .justify_center();
    if logo == AgentLogo::Antigravity || logo == AgentLogo::Cursor {
        // A light or black badge needs an edge to hold its shape on a matching tile.
        badge = badge
            .border_1()
            .border_color(gpui::hsla(0.0, 0.0, 0.5, 0.3));
    }
    if let Some(image) = logo.image() {
        badge = badge.child(img(image).size(px(mark)).object_fit(ObjectFit::Contain));
    }
    badge
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_agent_logo_rasterizes() {
        for logo in [
            AgentLogo::Claude,
            AgentLogo::Codex,
            AgentLogo::Antigravity,
            AgentLogo::Cursor,
        ] {
            assert!(logo.image().is_some(), "{logo:?} did not rasterize");
        }
    }
}
