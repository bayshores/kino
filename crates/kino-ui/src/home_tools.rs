//! Home's tools page: every tool of the tool browser as a card with its own clip, over Home's
//! light, with the prompt box under it. It also draws a tool's chip on its way into the box.

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, FontWeight, Hsla, Pixels, Role, ScrollHandle, Toggled, Window, div,
    linear_color_stop, linear_gradient, prelude::*, px,
};

use crate::cinema::{self, SlabTone};
use crate::drawer::DrawerEvent;
use crate::home_shelf::home_scale;
use crate::input::render_editable_line;
use crate::motion::{EASE_TRAVEL, lerp};
use crate::theme::{KinoTheme, hex, hexa};
use crate::tool_browser::{BrowserView, matching_tools, tool_picture};

/// The whole grid on the base window (1440 wide), and what is between two cards.
const GRID_W: f32 = 1200.0;
const GAP: f32 = 16.0;
const RADIUS: f32 = 12.0;
const RING: f32 = 3.0;

/// How long a chip flies into the prompt box.
pub(crate) const CHIP_FLIGHT: Duration = Duration::from_millis(500);

fn grid_w(window_w: f32, window_h: f32) -> f32 {
    (GRID_W * home_scale(window_w, window_h)).min(window_w - 48.0)
}

/// How many cards stand side by side.
pub(crate) fn columns(window: (f32, f32)) -> usize {
    match grid_w(window.0, window.1) {
        w if w >= 820.0 => 4,
        w if w >= 560.0 => 3,
        _ => 2,
    }
}

/// The `motion::remember_place` key of a tool's card.
pub(crate) fn card_place(id: &str) -> String {
    format!("home-tool-card:{id}")
}

/// The page. `t` 0 to 1 is how far it is open; `bottom` is where the prompt box begins. `foot` is
/// the color under the prompt when Home's picture hides the light there.
pub(crate) fn render_tools_page<F>(
    view: &BrowserView,
    scroll: &ScrollHandle,
    t: f32,
    bottom: f32,
    foot: Option<Hsla>,
    theme: &KinoTheme,
    on_event: F,
) -> AnyElement
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let (width, height) = view.window;
    let k = height / 940.0;
    let grid = grid_w(width, height);
    let left = (width - grid) * 0.5;
    let count = columns(view.window);
    let card_w = (grid - GAP * (count - 1) as f32) / count as f32;
    let card_h = card_w * 180.0 / 288.0;
    let ink = cinema::ink(theme);
    let tools = matching_tools(&view.query);

    let (focus, close) = (on_event.clone(), on_event.clone());
    let search = cinema::slab(SlabTone::Shade, theme)
        .id("home-tool-search")
        .role(Role::SearchInput)
        .aria_label("Search tools")
        .w(px(320.0_f32.min(grid * 0.4)))
        .h(px(46.0))
        .px(px(18.0))
        .rounded(px(12.0))
        .flex()
        .items_center()
        .text_size(px(16.0))
        .cursor_text()
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            focus(DrawerEvent::FocusToolSearch, window, cx);
        })
        .child(render_editable_line(
            &view.query,
            "Search tools",
            view.search_focused,
            ink,
            theme,
        ));
    let head = div()
        .absolute()
        .left(px(left))
        .w(px(grid))
        .top(px(66.0 * k))
        .h(px(50.0))
        .opacity(t)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .child(
            div()
                .text_size(px(lerp(30.0, 40.0, (grid / GRID_W).clamp(0.0, 1.0))))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ink)
                .whitespace_nowrap()
                .child("What should it use?"),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    cinema::button("home-tools-done", "Done", theme)
                        .spoken("Close the tools")
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            close(DrawerEvent::CloseTools, window, cx);
                        }),
                )
                .child(search),
        );

    let top = 144.0 * k;
    let mut cards = div()
        .id("home-tools-scroll")
        .absolute()
        .left(px(left - RING - 2.0))
        .w(px(grid + (RING + 2.0) * 2.0))
        .top(px(top - RING - 2.0))
        .h(px((bottom - 14.0 - top).max(120.0)))
        .p(px(RING + 2.0))
        .overflow_y_scroll()
        .track_scroll(scroll)
        .flex()
        .flex_col()
        .gap(px(GAP));
    if tools.is_empty() {
        cards = cards.child(
            div()
                .text_size(px(20.0))
                .text_color(ink)
                .opacity(t)
                .child(format!("No tool matches \"{}\"", view.query.trim())),
        );
    }
    for (row, line) in tools.chunks(count).enumerate() {
        cards = cards.child(div().flex().flex_shrink_0().gap(px(GAP)).children(
            line.iter().enumerate().map(|(column, tool)| {
                let tool = *tool;
                let at = row * count + column;
                // The cards come up one a little after the other.
                let own = (t * 1.5 - at as f32 * 0.04).clamp(0.0, 1.0);
                let picked = view.added.iter().any(|id| id == tool.id);
                let ring = if picked {
                    hex(cinema::SILVER)
                } else if view.cursor == Some(at) {
                    ink
                } else {
                    ink.opacity(0.0)
                };
                let (hover, click) = (on_event.clone(), on_event.clone());
                div()
                    .id(gpui::ElementId::Name(
                        format!("home-tool-{}", tool.id).into(),
                    ))
                    .role(Role::Button)
                    .aria_label(tool.title)
                    .aria_description(tool.about)
                    .aria_toggled(if picked {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .when(view.cursor == Some(at), |el| el.aria_active_descendant())
                    .relative()
                    .top(px((1.0 - own) * 36.0))
                    .w(px(card_w))
                    .h(px(card_h))
                    .flex_shrink_0()
                    .opacity(own)
                    .cursor_pointer()
                    .on_hover(move |over, window, cx| {
                        hover(DrawerEvent::HoverTool(tool.id, *over), window, cx);
                    })
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        click(DrawerEvent::ToggleTool(tool.id), window, cx);
                    })
                    .child(tool_picture(tool, view.clip.as_ref(), RADIUS))
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(px(74.0_f32.min(card_h)))
                            .rounded_b(px(RADIUS))
                            .bg(linear_gradient(
                                180.0,
                                linear_color_stop(hexa(0x05070c00), 0.0),
                                linear_color_stop(hexa(0x05070cb8), 1.0),
                            )),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(14.0))
                            .bottom(px(11.0))
                            .text_size(px(17.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(gpui::white())
                            .whitespace_nowrap()
                            .child(tool.title),
                    )
                    .child(crate::motion::remember_place(card_place(tool.id)))
                    // Outside the picture, so picking a card moves nothing.
                    .child(
                        div()
                            .absolute()
                            .inset(px(-RING))
                            .rounded(px(RADIUS + RING))
                            .border(px(RING))
                            .border_color(ring),
                    )
            }),
        ));
    }
    // Rows that go on under the prompt fade out; at the end of the list nothing hides them.
    let hidden = f32::from(scroll.max_offset().y) + f32::from(scroll.offset().y);
    let strength = (hidden / 24.0).clamp(0.0, 1.0) * t;
    let list_h = (bottom - 14.0 - top).max(120.0);
    let edge = div()
        .absolute()
        .left(px(left - RING - 2.0))
        .w(px(grid + (RING + 2.0) * 2.0))
        .top(px(top - RING - 2.0))
        .h(px(list_h))
        .child(match foot {
            None => crate::light_field::soft_edge(crate::light_field::Edge::Bottom, 64.0, strength),
            Some(color) => div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(px(64.0))
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(color.opacity(0.0), 0.0),
                    linear_color_stop(color.opacity(strength), 1.0),
                )),
        });
    div()
        .absolute()
        .inset_0()
        .child(head)
        .child(cards)
        .child(edge)
        .into_any_element()
}

/// A tool's chip on its way into the prompt box.
#[derive(Clone, Debug)]
pub(crate) struct ChipFlight {
    pub(crate) id: String,
    pub(crate) title: &'static str,
    from: Bounds<Pixels>,
    started: Instant,
}

impl ChipFlight {
    /// From the chip under the prompt or the tool's card, whichever was clicked.
    pub(crate) fn new(id: &str, on_tools_page: bool) -> Option<Self> {
        let tool = crate::tool_browser::find_tool(id)?;
        let key = if on_tools_page {
            card_place(id)
        } else {
            crate::new_video::tool_offer_place(id)
        };
        crate::motion::forget_place(&crate::new_video::tool_chip_place(id));
        Some(Self {
            id: id.to_string(),
            title: tool.title,
            from: crate::motion::remembered_place(&key)?,
            started: crate::motion::now(),
        })
    }

    /// The flying chip, or `None` once it has landed.
    pub(crate) fn draw(&self, theme: &KinoTheme) -> Option<AnyElement> {
        let t = crate::motion::since(self.started).as_secs_f32() / CHIP_FLIGHT.as_secs_f32();
        if t >= 1.0 {
            return None;
        }
        let t = EASE_TRAVEL.sample(t);
        let to = crate::motion::remembered_place(&crate::new_video::tool_chip_place(&self.id));
        let size = to.map_or(self.from.size, |to| to.size);
        // A card's chip begins where the card's name stands.
        let mut from = self.from;
        if from.size.height > px(60.0) {
            from.origin.y = from.bottom() - size.height - px(4.0);
            from.origin.x += px(4.0);
            from.size = size;
        }
        let at = crate::motion::grow_window(from, to.unwrap_or(from), t);
        // It rises a little on its way, so it does not slide through the words it passes.
        let hop = (t * std::f32::consts::PI).sin() * 14.0;
        Some(
            div()
                .absolute()
                .left(at.origin.x)
                .top(at.origin.y - px(hop))
                .w(at.size.width)
                .h(at.size.height)
                .rounded(px(12.0))
                .bg(hexa(0x1a222be6))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(cinema::ink(theme))
                .whitespace_nowrap()
                .child(self.title)
                .into_any_element(),
        )
    }
}
