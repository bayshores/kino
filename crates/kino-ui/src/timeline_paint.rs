//! How the timeline is painted: cards, pictures and words are listed once a frame in a [`Sheet`],
//! which is drawn whole up to its right edge and in thin steps of falling strength from there, so
//! the timeline fades out over the light instead of ending at a line.

use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, Bounds, ContentMask, Corners, Div, FontWeight, Hsla, Pixels, RenderImage,
    SharedString, TextAlign, TextRun, Window, canvas, div, point, prelude::*, px, size,
};

/// The width over which the right edge fades out.
pub const EDGE_FADE: f32 = 72.0;
/// One point each: wider parts show as stripes on the light theme.
const EDGE_STEPS: usize = 72;

/// A box in the sheet: left, top, width, height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Place {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    fn at(self, origin: gpui::Point<Pixels>) -> Bounds<Pixels> {
        Bounds::new(
            point(origin.x + px(self.x), origin.y + px(self.y)),
            size(px(self.w.max(0.0)), px(self.h.max(0.0))),
        )
    }

    fn crosses(self, (from, to): (f32, f32)) -> bool {
        self.x < to && self.x + self.w > from
    }
}

#[derive(Clone)]
pub enum Mark {
    Box {
        place: Place,
        radius: f32,
        fill: Hsla,
        /// Width and color of a line inside the box's edge.
        line: Option<(f32, Hsla)>,
    },
    /// Words on one line, centered on `place`'s height and cut at its right edge.
    Words {
        place: Place,
        text: SharedString,
        size: f32,
        weight: FontWeight,
        color: Hsla,
    },
    /// A picture that covers `place`, seen only inside `within`.
    Picture {
        place: Place,
        within: Place,
        /// How round its left and its right corners are.
        round: (f32, f32),
        image: Arc<RenderImage>,
    },
    /// Light or shade that goes from one color into another, along `angle` (180 = downward).
    Shade {
        place: Place,
        round: (f32, f32),
        angle: f32,
        colors: (Hsla, Hsla),
    },
}

fn sides((left, right): (f32, f32)) -> Corners<Pixels> {
    Corners {
        top_left: px(left),
        bottom_left: px(left),
        top_right: px(right),
        bottom_right: px(right),
    }
}

impl Mark {
    fn place(&self) -> Place {
        match self {
            Mark::Box { place, .. } | Mark::Words { place, .. } | Mark::Shade { place, .. } => {
                *place
            }
            Mark::Picture { within, .. } => *within,
        }
    }

    pub fn paint(&self, origin: gpui::Point<Pixels>, window: &mut Window, cx: &mut gpui::App) {
        match self {
            Mark::Box {
                place,
                radius,
                fill,
                line,
            } => {
                let (width, color) = line.unwrap_or((0.0, gpui::transparent_black()));
                window.paint_quad(gpui::quad(
                    place.at(origin),
                    Corners::all(px(*radius)),
                    *fill,
                    px(width),
                    color,
                    gpui::BorderStyle::Solid,
                ));
            }
            Mark::Words {
                place,
                text,
                size: text_size,
                weight,
                color,
            } => {
                let bounds = place.at(origin);
                let mut font = window.text_style().font();
                font.weight = *weight;
                let run = TextRun {
                    len: text.len(),
                    font,
                    color: *color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line =
                    window
                        .text_system()
                        .shape_line(text.clone(), px(*text_size), &[run], None);
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    let _ = line.paint(
                        bounds.origin,
                        px(place.h),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                });
            }
            Mark::Picture {
                place,
                within,
                round,
                image,
            } => {
                let seen = within.at(origin).intersect(&place.at(origin));
                let _ = window.paint_image(
                    seen,
                    cover(place.at(origin), image),
                    sides(*round),
                    image.clone(),
                    0,
                    false,
                );
            }
            Mark::Shade {
                place,
                round,
                angle,
                colors: (from, to),
            } => window.paint_quad(gpui::quad(
                place.at(origin),
                sides(*round),
                gpui::linear_gradient(
                    *angle,
                    gpui::linear_color_stop(*from, 0.0),
                    gpui::linear_color_stop(*to, 1.0),
                ),
                px(0.0),
                gpui::transparent_black(),
                gpui::BorderStyle::Solid,
            )),
        }
    }
}

/// Where `image` is drawn so that it covers `bounds` without being stretched.
pub(crate) fn cover(bounds: Bounds<Pixels>, image: &RenderImage) -> Bounds<Pixels> {
    let picture = image.size(0);
    let (iw, ih) = (
        i32::from(picture.width).max(1) as f32,
        i32::from(picture.height).max(1) as f32,
    );
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let scale = (w / iw).max(h / ih);
    let (dw, dh) = (iw * scale, ih * scale);
    Bounds::new(
        point(
            bounds.origin.x + px((w - dw) * 0.5),
            bounds.origin.y + px((h - dh) * 0.5),
        ),
        size(px(dw), px(dh)),
    )
}

/// A picture that fills its element, cropped to its shape.
pub fn cover_picture(image: Arc<RenderImage>, radius: f32) -> Div {
    div().child(
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let place = cover(bounds, &image);
                let corners = Corners::all(px(radius));
                let _ = window.paint_image(bounds, place, corners, image.clone(), 0, false);
            },
        )
        .size_full(),
    )
}

/// Everything painted this frame, in order. Marks that are fading stand in a layer of their own.
#[derive(Clone, Default)]
pub struct Sheet {
    layers: Vec<(f32, Vec<Mark>)>,
}

impl Sheet {
    pub fn add(&mut self, strength: f32, mark: Mark) {
        if strength <= 0.004 {
            return;
        }
        let strength = if strength > 0.996 { 1.0 } else { strength };
        match self.layers.last_mut() {
            Some((held, marks)) if *held == strength => marks.push(mark),
            _ => self.layers.push((strength, vec![mark])),
        }
    }

    /// Everything on `other`, at `strength`.
    pub fn join(&mut self, other: Sheet, strength: f32) {
        for (own, marks) in other.layers {
            for mark in marks {
                self.add(own * strength, mark);
            }
        }
    }

    /// The sheet as elements that fill a box `width` wide and `height` high.
    pub fn draw(self, width: f32, height: f32) -> Vec<AnyElement> {
        let sheet = Rc::new(self.layers);
        let solid = (width - EDGE_FADE).floor().max(0.0);
        let step = EDGE_FADE / EDGE_STEPS as f32;
        let mut parts = vec![(0.0, solid, 1.0)];
        for index in 0..EDGE_STEPS {
            let left = solid + index as f32 * step;
            let share = 1.0 - (index as f32 + 0.5) / EDGE_STEPS as f32;
            // Eased, so neither end of the fade shows as a line.
            parts.push((left, step, share * share * (3.0 - 2.0 * share)));
        }
        parts
            .into_iter()
            .map(|(left, part_w, strength)| {
                let span = (left, left + part_w);
                let mut part = div()
                    .absolute()
                    .left(px(left))
                    .top_0()
                    .w(px(part_w))
                    .h(px(height))
                    .overflow_hidden()
                    .when(strength < 1.0, |el| el.opacity(strength));
                for (index, (fade, marks)) in sheet.iter().enumerate() {
                    if !marks.iter().any(|mark| mark.place().crosses(span)) {
                        continue;
                    }
                    let sheet = sheet.clone();
                    let body = canvas(
                        |_, _, _| (),
                        move |bounds, (), window, cx| {
                            for mark in &sheet[index].1 {
                                if mark.place().crosses(span) {
                                    mark.paint(bounds.origin, window, cx);
                                }
                            }
                        },
                    )
                    .size_full();
                    part = part.child(
                        div()
                            .absolute()
                            .left(px(-left))
                            .top_0()
                            .w(px(width))
                            .h(px(height))
                            .when(*fade < 1.0, |el| el.opacity(*fade))
                            .child(body),
                    );
                }
                part.into_any_element()
            })
            .collect()
    }
}
