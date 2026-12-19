//! Draws the stage desk (see `desk`): the newest thing the agent opened fills the left of the
//! picture in large type; each older one glides back into a column on the right, smaller and
//! dimmer, until it fades out. Nothing has a card, border or frame: type and pictures sit on the
//! stage itself. Motion runs only when something arrives, so a still desk costs no frames.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    Div, FontWeight, Hsla, ObjectFit, SharedString, canvas, div, img, point, prelude::*, px,
    relative, size,
};

use crate::desk::{DeskEntry, DeskItem};
use crate::state::AppState;
use crate::theme::{BundledFonts, KinoTheme, ThemeMode, hex};

/// How long an item takes to move to its new place on the desk.
const DESK_GLIDE: Duration = Duration::from_millis(380);
/// Size of an item one step back, against the front one.
const PILE_SCALE: f32 = 0.5;
/// Each further step back shrinks the item by this much more.
const PILE_SHRINK: f32 = 0.84;
/// Share of a pile item's height that shows (its top part).
const PILE_SHOWN: f32 = 0.5;
/// Opacity by depth: the front item, then each step back.
const DEPTH_OPACITY: [f32; 6] = [1.0, 0.62, 0.42, 0.26, 0.12, 0.0];
/// Narrowest frame that shows the pile beside the front item.
const PILE_MIN_FRAME_W: f32 = 520.0;

/// Where the desk sits in the frame, in pixels.
#[derive(Clone, Copy)]
struct Geo {
    frame_w: f32,
    pad: f32,
    front_w: f32,
    front_h: f32,
    pile_x: f32,
    show_pile: bool,
    /// Type size against a 900-pixel-wide frame.
    zoom: f32,
}

impl Geo {
    fn new(frame_w: f32, frame_h: f32) -> Self {
        let pad = (frame_w * 0.055).clamp(18.0, 64.0);
        let show_pile = frame_w >= PILE_MIN_FRAME_W;
        let front_w = if show_pile {
            frame_w * 0.58 - pad
        } else {
            frame_w - pad * 2.0
        };
        Self {
            frame_w,
            pad,
            front_w,
            front_h: (frame_h - pad * 2.0).max(40.0),
            pile_x: frame_w * 0.655,
            show_pile,
            zoom: (frame_w / 900.0).clamp(0.55, 1.6),
        }
    }

    /// The pose of an item `depth` steps back (fractional while it glides; below 0 while it
    /// arrives from the left).
    fn pose(&self, depth: f32) -> Pose {
        if depth <= 0.0 {
            let d = depth.max(-1.0);
            return Pose {
                left: self.pad + d * self.frame_w * 0.10,
                top: self.pad,
                width: self.front_w,
                height: self.front_h,
                scale: 1.0,
                opacity: 1.0 + d,
            };
        }
        if !self.show_pile {
            let d = depth.min(1.0);
            return Pose {
                left: self.pad + d * self.frame_w * 0.08,
                opacity: 1.0 - d,
                ..self.pose(0.0)
            };
        }
        let below = depth.floor() as usize;
        let t = depth - below as f32;
        let a = self.step_pose(below);
        let b = self.step_pose(below + 1);
        Pose {
            left: lerp(a.left, b.left, t),
            top: lerp(a.top, b.top, t),
            width: lerp(a.width, b.width, t),
            height: lerp(a.height, b.height, t),
            scale: lerp(a.scale, b.scale, t),
            opacity: lerp(a.opacity, b.opacity, t),
        }
    }

    /// The pose at a whole number of steps back.
    fn step_pose(&self, depth: usize) -> Pose {
        if depth == 0 {
            return self.pose(0.0);
        }
        let mut top = self.pad;
        for step in 1..depth {
            top += self.front_h * pile_scale(step) * PILE_SHOWN + self.pad * 0.5;
        }
        let scale = pile_scale(depth);
        Pose {
            left: self.pile_x + (depth - 1) as f32 * self.frame_w * 0.012,
            top,
            width: self.front_w * scale,
            height: self.front_h * scale * PILE_SHOWN,
            scale,
            opacity: DEPTH_OPACITY[depth.min(DEPTH_OPACITY.len() - 1)],
        }
    }
}

fn pile_scale(depth: usize) -> f32 {
    PILE_SCALE * PILE_SHRINK.powi(depth.saturating_sub(1) as i32)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[derive(Clone, Copy)]
struct Pose {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    scale: f32,
    opacity: f32,
}

/// Inks for the desk on the stage's own color.
#[derive(Clone, Copy)]
struct Inks {
    ink: Hsla,
    dim: Hsla,
    faint: Hsla,
    alert: Hsla,
    /// The stage's own color, under everything.
    stage: Hsla,
}

impl Inks {
    fn of(theme: &KinoTheme) -> Self {
        if theme.mode == ThemeMode::Dark {
            Self {
                ink: hex(0xf3f5f9),
                dim: hex(0x8593a8),
                faint: hex(0x3a4352),
                alert: theme.needs_orange,
                stage: hex(0x07090e),
            }
        } else {
            Self {
                ink: hex(0x12161f),
                dim: hex(0x5b6577),
                faint: hex(0xc3cad6),
                alert: theme.needs_orange,
                stage: hex(0xeef1f6),
            }
        }
    }
}

/// The desk for a stage with no picture yet, or the plain words for an empty, idle one.
/// `None` once the video has a picture.
pub(crate) fn render_desk(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    frame_w: f32,
    frame_h: f32,
) -> Option<Div> {
    if !state.stage_awaiting_visuals() {
        return None;
    }
    let inks = Inks::of(theme);
    let geo = Geo::new(frame_w, frame_h);
    let working = state.voice.working || state.crew.iter().any(|c| c.working);
    if state.desk.is_empty() {
        let (head, detail) = if state.held {
            ("Agent paused", "Resume when you are ready to continue.")
        } else if !working {
            (
                "Ready for your first scene",
                "Send a note to start building.",
            )
        } else {
            return Some(div());
        };
        return Some(idle_words(head, detail, inks, fonts, geo.zoom));
    }
    let count = state.desk.len();
    let mut desk = div().size_full().relative();
    for (index, entry) in state.desk.iter().enumerate() {
        let depth = (count - 1 - index) as f32;
        let (entry, fonts) = (entry.clone(), fonts.clone());
        let id = SharedString::from(format!("desk-{}", entry.key));
        // Only the newest item slides in; older ones first appear where they already sit and
        // glide from there when something new arrives.
        let start = if depth == 0.0 { -1.0 } else { depth };
        desk = desk.child(
            crate::motion::tween(id, depth, move |d| {
                place(&entry, geo.pose(d), inks, &fonts, geo)
            })
            .from(start)
            .duration(DESK_GLIDE),
        );
    }
    Some(desk)
}

/// The words on an empty stage, centered.
fn idle_words(head: &str, detail: &str, inks: Inks, fonts: &BundledFonts, zoom: f32) -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(8.0 * zoom))
        .child(
            div()
                .font_family(fonts.display.clone())
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(24.0 * zoom))
                .text_color(inks.ink)
                .child(head.to_string()),
        )
        .child(
            div()
                .text_size(px(14.0 * zoom))
                .text_color(inks.dim)
                .child(detail.to_string()),
        )
}

/// One item at its pose. Stepping back, its lower edge fades into the stage, so words cut by
/// its shorter box never end on half a line.
fn place(entry: &DeskEntry, pose: Pose, inks: Inks, fonts: &BundledFonts, geo: Geo) -> Div {
    let z = geo.zoom * pose.scale;
    let back = (1.0 - pose.scale) / (1.0 - PILE_SCALE);
    let mut item = div()
        .absolute()
        .left(px(pose.left))
        .top(px(pose.top))
        .w(px(pose.width.max(1.0)))
        .h(px(pose.height.max(1.0)))
        .overflow_hidden()
        .opacity(pose.opacity.clamp(0.0, 1.0))
        .child(body(entry, pose, inks, fonts, z));
    if back > 0.01 {
        let stage = inks.stage;
        item = item.child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(relative(0.45))
                .bg(gpui::linear_gradient(
                    180.0,
                    gpui::linear_color_stop(stage.opacity(0.0), 0.0),
                    gpui::linear_color_stop(stage.opacity(back.min(1.0)), 1.0),
                )),
        );
    }
    item
}

/// What one item shows, its type `z` times its size at the front.
fn body(entry: &DeskEntry, pose: Pose, inks: Inks, fonts: &BundledFonts, z: f32) -> Div {
    let width = pose.width.max(1.0);
    let full_h = pose.height / if pose.scale < 1.0 { PILE_SHOWN } else { 1.0 };
    let display = |text: String, size: f32, color: Hsla| {
        div()
            .flex_shrink_0()
            .font_family(fonts.display.clone())
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(size * z))
            .line_height(relative(1.12))
            .text_color(color)
            .child(text)
    };
    let mono = |text: String, size: f32, color: Hsla| {
        div()
            .flex_shrink_0()
            .font_family(fonts.code_mono.clone())
            .text_size(px(size * z))
            .line_height(relative(1.45))
            .text_color(color)
            .child(text)
    };
    let column = div().size_full().flex().flex_col().gap(px(14.0 * z));
    match &entry.item {
        DeskItem::Brief { text } => {
            let chars = text.chars().count();
            let size = match chars {
                0..=80 => 40.0,
                81..=160 => 33.0,
                161..=320 => 27.0,
                _ => 22.0,
            };
            div()
                .size_full()
                .flex()
                .gap(px(10.0 * z))
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .font_weight(FontWeight::EXTRA_BOLD)
                        .text_size(px(size * 1.9 * z))
                        .line_height(relative(0.9))
                        .text_color(inks.faint)
                        .child("\u{201c}"),
                )
                .child(
                    display(text.clone(), size, inks.ink)
                        .flex_1()
                        .min_w_0()
                        .line_clamp(9),
                )
        }
        DeskItem::FileText { name, lines } => {
            let mut text = div().flex_shrink_0().flex().flex_col().min_w_0();
            for (ix, line) in lines.iter().enumerate() {
                let row = mono(
                    if line.is_empty() {
                        " ".to_string()
                    } else {
                        line.clone()
                    },
                    13.5,
                    inks.dim,
                )
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis();
                text = text.child(
                    crate::motion::entrance(
                        SharedString::from(format!("desk-line-{}-{ix}", entry.key)),
                        row,
                    )
                    .rise(4.0 * z)
                    .delay(Duration::from_millis(30 * ix as u64)),
                );
            }
            column
                .child(display(name.clone(), 26.0, inks.ink).line_clamp(2))
                .child(text)
        }
        DeskItem::Picture { name, path } => column
            .child(
                div().flex_1().min_h_0().w_full().child(
                    img(PathBuf::from(path))
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                ),
            )
            .child(caption(name, inks, fonts, z)),
        DeskItem::Reference { title, strip } => column
            .child(
                div().w_full().h(px(full_h * 0.55)).child(
                    img(PathBuf::from(strip))
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                ),
            )
            .child(display(title.clone(), 22.0, inks.ink).line_clamp(2)),
        DeskItem::Sound { name, peaks, .. } => {
            let wave_h = (full_h * 0.42).max(8.0);
            let bars = peaks.clone();
            let ink = inks.ink;
            let has_wave = !bars.is_empty();
            column
                .justify_center()
                .child(display(name.clone(), 30.0, inks.ink).line_clamp(2))
                .child(crate::motion::tween_on(
                    SharedString::from(format!("desk-wave-{}", entry.key)),
                    has_wave,
                    move |t| wave(bars, ink.opacity(0.85 * t)).w(px(width)).h(px(wave_h)),
                ))
        }
        DeskItem::Words { said, target } => {
            let mut col = column.child(display(said.clone(), 30.0, inks.ink).line_clamp(4));
            if !target.is_empty() && target != said {
                col = col.child(mono(target.clone(), 14.0, inks.dim).line_clamp(3));
            }
            col
        }
        DeskItem::Access {
            places,
            said,
            running,
        } => {
            let sentence = format!(
                "{} {}",
                if *running { "Looking in" } else { "Looked in" },
                crate::drawer::join_places(places)
            );
            let mut words = div()
                .flex_1()
                .min_w_0()
                .py(px(2.0 * z))
                .flex()
                .flex_col()
                .gap(px(12.0 * z))
                .child(display(sentence, 32.0, inks.alert).line_clamp(3))
                .child(display(said.clone(), 20.0, inks.ink).line_clamp(3));
            if *running {
                words = words.child(
                    div()
                        .text_size(px(15.0 * z))
                        .text_color(inks.dim)
                        .child("macOS may ask you to allow kino."),
                );
            }
            div()
                .w_full()
                .flex_shrink_0()
                .flex()
                .gap(px(16.0 * z))
                .child(div().w(px((3.0 * z).max(1.5))).bg(inks.alert))
                .child(words)
        }
    }
}

/// A file's name under its picture, one line.
fn caption(name: &str, inks: Inks, fonts: &BundledFonts, z: f32) -> Div {
    div()
        .w_full()
        .font_family(fonts.display.clone())
        .font_weight(FontWeight::MEDIUM)
        .text_size(px(16.0 * z))
        .text_color(inks.dim)
        .whitespace_nowrap()
        .overflow_hidden()
        .text_ellipsis()
        .child(name.to_string())
}

/// A song's loudness as bars mirrored about the middle line.
fn wave(bars: Vec<f32>, color: Hsla) -> gpui::Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            if bars.is_empty() {
                return;
            }
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let step = w / bars.len() as f32;
            let bar_w = (step * 0.56).max(1.0);
            let mid = h / 2.0;
            for (ix, level) in bars.iter().enumerate() {
                let bar_h = (level.clamp(0.0, 1.0) * h).max(1.0);
                window.paint_quad(gpui::fill(
                    gpui::Bounds::new(
                        point(
                            bounds.origin.x + px(ix as f32 * step),
                            bounds.origin.y + px(mid - bar_h / 2.0),
                        ),
                        size(px(bar_w), px(bar_h)),
                    ),
                    color,
                ));
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desk_poses_step_back_smaller_dimmer_and_to_the_right() {
        let geo = Geo::new(900.0, 506.0);
        let front = geo.pose(0.0);
        let one = geo.pose(1.0);
        let two = geo.pose(2.0);
        assert!(one.left > front.left + front.width * 0.9);
        assert!(two.top > one.top + one.height);
        assert!(front.scale > one.scale && one.scale > two.scale);
        assert!(front.opacity > one.opacity && one.opacity > two.opacity);
        assert_eq!(geo.pose(5.0).opacity, 0.0);
        assert_eq!(geo.pose(-1.0).opacity, 0.0);
        let half = geo.pose(0.5);
        assert!(half.left > front.left && half.left < one.left);
        // A narrow stage shows the front item only.
        let narrow = Geo::new(400.0, 225.0);
        assert_eq!(narrow.pose(1.0).opacity, 0.0);
    }
}
