//! How the project pictures of Home look: each picture with its name and what can be done with it,
//! and the line that finds a project.

use std::rc::Rc;
use std::sync::Arc;

use gpui::{AnyElement, Corners, FontWeight, RenderImage, Role, canvas, div, prelude::*, px};

use super::tilt::TILT_MARGIN;
use super::{
    BASE_H, CARD_RADIUS, FIND_Y, HomeShelf, NAME_MARGIN, Placed, ROW_MIDDLE_Y, ShelfEvent,
    ShelfHandler, home_scale,
};
use crate::cinema::{self, ButtonSize, SlabTone};
use crate::motion::lerp;
use crate::projects::ProjectsEvent;
use crate::reach::Reach;
use crate::state::{AppState, ProjectsFilter};
use crate::theme::KinoTheme;
use crate::ui_rules::{ControlRole, claim_control};

impl HomeShelf {
    /// The pictures as `update` left them. Without `on_event` they take no clicks.
    pub(crate) fn draw(
        &self,
        state: &AppState,
        theme: &KinoTheme,
        search_focused: bool,
        on_event: Option<&ShelfHandler>,
    ) -> AnyElement {
        let s = home_scale(self.window.0, self.window.1);
        let line = self
            .placed
            .iter()
            .map(|p| p.line)
            .fold(if self.open { 0.02 } else { 0.0 }, f32::max);
        let mut layer = div().absolute().inset_0().size_full();
        if let Some(on_event) = on_event.filter(|_| self.open) {
            let on_event = on_event.clone();
            layer = layer.child(
                div()
                    .id("home-row")
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(ROW_MIDDLE_Y / BASE_H * self.window.1 - 134.0 * s))
                    .h(px(330.0 * s))
                    .on_scroll(move |event, window, cx| {
                        let by = event.delta.pixel_delta(px(40.0));
                        let (x, y) = (f32::from(by.x), f32::from(by.y));
                        let by = if x.abs() >= y.abs() { x } else { y };
                        on_event(ShelfEvent::Scroll(by), window, cx);
                        cx.stop_propagation();
                    }),
            );
        }
        for placed in &self.placed {
            layer = layer.child(self.picture(placed, theme, s, on_event));
        }
        // With every project in the trash no picture floats: the way to them stands alone.
        let nothing = self.row().next().is_none() && (self.open || !state.projects.is_empty());
        let line = if nothing { 1.0 } else { line };
        if line > 0.01 {
            layer = layer.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(FIND_Y / BASE_H * self.window.1))
                    .flex()
                    .justify_center()
                    .opacity(line.clamp(0.0, 1.0))
                    .child(find_line(state, theme, search_focused, on_event)),
            );
            if self.open && self.row().next().is_none() {
                layer = layer.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(ROW_MIDDLE_Y / BASE_H * self.window.1 - 14.0))
                        .flex()
                        .justify_center()
                        .text_size(px(20.0))
                        .text_color(cinema::ink(theme))
                        .child(crate::reach::says(match state.projects_filter {
                            _ if !state.projects_query.trim().is_empty() => {
                                "No project with that name"
                            }
                            ProjectsFilter::Trash => "Trash is empty",
                            _ => "Nothing here",
                        })),
                );
            }
        }
        layer.into_any_element()
    }

    fn picture(
        &self,
        placed: &Placed,
        theme: &KinoTheme,
        s: f32,
        on_event: Option<&ShelfHandler>,
    ) -> AnyElement {
        let r = placed.rect;
        let (w, h) = (r.size.width, r.size.height);
        // The straight picture comes in over the tilted one, which then goes: both are never
        // half clear at once, so the picture does not blink on its way.
        let (straight_a, tilted_a) = if placed.tilted.is_some() {
            (
                (placed.line / 0.4).clamp(0.0, 1.0),
                1.0 - ((placed.line - 0.3) / 0.3).clamp(0.0, 1.0),
            )
        } else {
            (if placed.line > 0.0 { 1.0 } else { 0.0 }, 0.0)
        };
        let radius = lerp(10.0, CARD_RADIUS, placed.line);
        // A video opens out of its picture and comes back into it (`shell_pages`).
        let place = crate::projects::card_picture_key(&placed.id);
        let mut frame = div()
            .id(gpui::ElementId::Name(
                format!("home-poster-{}", placed.id).into(),
            ))
            .absolute()
            .left(r.origin.x)
            .top(r.origin.y)
            .w(w)
            .h(h)
            .opacity(placed.alpha.clamp(0.0, 1.0) * crate::motion::place_opacity(&place));
        if placed.straight.is_none() && placed.line > 0.0 {
            frame = frame.child(
                cinema::slab(SlabTone::Shade, theme)
                    .size_full()
                    .opacity(placed.line),
            );
        }
        if let Some(image) = placed.tilted.clone().filter(|_| tilted_a > 0.0) {
            let margin = w * TILT_MARGIN;
            frame = frame.child(
                div()
                    .absolute()
                    .left(-margin)
                    .top(-margin)
                    .w(w + margin * 2.0)
                    .h(h + margin * 2.0)
                    .opacity(tilted_a)
                    .child(paint_picture(image, 0.0)),
            );
        }
        if let Some(image) = placed.straight.clone().filter(|_| straight_a > 0.0) {
            frame = frame.child(
                div()
                    .size_full()
                    .opacity(straight_a)
                    .child(paint_picture(image, radius)),
            );
        }
        if on_event.is_some() {
            frame = frame.child(
                div()
                    .absolute()
                    .inset_0()
                    .child(crate::motion::remember_place(place)),
            );
        }
        if let Some(on_event) = on_event.filter(|_| !placed.trashed) {
            let (open, id) = (self.open, placed.id.clone());
            let click = on_event.clone();
            let ink = cinema::ink(theme);
            frame = frame
                .control(
                    Role::Button,
                    if open {
                        format!("Open {}", placed.title)
                    } else {
                        format!("Show all projects, {} first", placed.title)
                    },
                    theme,
                )
                .aria_description(placed.day.clone())
                .rounded(px(radius))
                .focus_visible(move |f| f.border_2().border_color(ink))
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    let event = if open {
                        ShelfEvent::Projects(ProjectsEvent::OpenProject(id.clone()))
                    } else {
                        ShelfEvent::LineUp(id.clone())
                    };
                    click(event, window, cx);
                });
        }
        if let Some(on_event) = on_event.filter(|_| self.open) {
            let (point, id) = (on_event.clone(), placed.id.clone());
            frame = frame.on_mouse_move(move |_, window, cx| {
                point(ShelfEvent::Point(id.clone()), window, cx);
            });
        }
        // Names wait until the row almost stands, so none passes over another.
        let named = ((placed.line - 0.92) / 0.08).clamp(0.0, 1.0) * placed.alpha;
        if named < 0.01 {
            return frame.into_any_element();
        }
        div()
            .child(frame)
            .child(self.name(placed, theme, s, named, on_event))
            .into_any_element()
    }

    /// The name and its line (`day_words`) under a picture of the row, and what can be done with the
    /// project beside the large one.
    fn name(
        &self,
        placed: &Placed,
        theme: &KinoTheme,
        s: f32,
        alpha: f32,
        on_event: Option<&ShelfHandler>,
    ) -> AnyElement {
        let r = placed.rect;
        let left = f32::from(r.left()).max(NAME_MARGIN);
        let width = (f32::from(r.right()) - left).max(0.0);
        let ink = cinema::ink(theme);
        let (name, day) = (lerp(18.0, 26.0, placed.big), lerp(16.0, 17.0, placed.big));
        let mut line = div()
            .absolute()
            .left(px(left))
            .top(r.bottom() + px(lerp(14.0, 16.0, placed.big) * s.min(1.0)))
            .w(px(width))
            .opacity(alpha)
            .flex()
            .items_start()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_color(ink)
                    .child(
                        div()
                            .text_size(px(name))
                            .line_height(gpui::relative(1.3))
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(placed.title.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(day))
                            .line_height(gpui::relative(1.4))
                            .truncate()
                            .child(placed.day.clone()),
                    ),
            );
        if let Some(on_event) = on_event.filter(|_| placed.focused && self.open) {
            let stands = ((placed.line - 0.97) / 0.03).clamp(0.0, 1.0);
            let shown = ((placed.big - 0.5) / 0.5).clamp(0.0, 1.0) * stands;
            if shown > 0.01 {
                line = line.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .gap(px(6.0))
                        .opacity(shown)
                        .children(actions(placed, theme, on_event)),
                );
            }
        }
        line.into_any_element()
    }
}

/// What can be done with a project besides opening it.
fn actions(placed: &Placed, theme: &KinoTheme, on_event: &ShelfHandler) -> Vec<AnyElement> {
    let id = placed.id.clone();
    let list: [(&str, String, ProjectsEvent); 2] = if placed.trashed {
        [
            (
                "Restore",
                format!("Restore {}", placed.title),
                ProjectsEvent::RestoreProject(id.clone()),
            ),
            (
                "Delete forever",
                format!("Delete {} forever", placed.title),
                ProjectsEvent::DeleteProjectForever(id),
            ),
        ]
    } else {
        [
            (
                "Copy",
                format!("Make a copy of {}", placed.title),
                ProjectsEvent::DuplicateProject(id.clone()),
            ),
            (
                "Trash",
                format!("Move {} to the trash", placed.title),
                ProjectsEvent::TrashProject(id),
            ),
        ]
    };
    list.into_iter()
        .map(|(label, spoken, event)| {
            let on_event = on_event.clone();
            cinema::button(
                gpui::ElementId::Name(format!("home-{label}-{}", placed.id).into()),
                label,
                theme,
            )
            .size(ButtonSize::Small)
            .spoken(spoken)
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                on_event(ShelfEvent::Projects(event.clone()), window, cx);
            })
            .into_any_element()
        })
        .collect()
}

/// Whether the search is in use: then it stands where its button was.
fn finding(state: &AppState, search_focused: bool) -> bool {
    search_focused
        || !state.projects_query.trim().is_empty()
        || state.projects_filter != ProjectsFilter::Mine
}

/// "Find a project", or the search field with the choice of which projects the row shows.
fn find_line(
    state: &AppState,
    theme: &KinoTheme,
    search_focused: bool,
    on_event: Option<&ShelfHandler>,
) -> AnyElement {
    let send: ShelfHandler = match on_event {
        Some(on_event) => on_event.clone(),
        None => Rc::new(|_, _, _| {}),
    };
    if on_event.is_some() {
        claim_control(ControlRole::ProjectPicker, "home-find");
    }
    if !finding(state, search_focused) {
        return cinema::button("home-find", "Find a project", theme)
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                send(ShelfEvent::Projects(ProjectsEvent::FocusSearch), window, cx);
            })
            .into_any_element();
    }
    let ink = cinema::ink(theme);
    let (focus, clear) = (send.clone(), send.clone());
    let button_theme = *theme;
    let field = cinema::slab(SlabTone::Shade, theme)
        .id("home-find-field")
        .role(Role::TextInput)
        .aria_label("Find a project")
        .w(px(280.0))
        .h(px(40.0))
        .pl(px(16.0))
        .pr(px(6.0))
        .rounded(px(12.0))
        .flex()
        .items_center()
        .justify_between()
        .text_size(px(16.0))
        .cursor_text()
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            focus(ShelfEvent::Projects(ProjectsEvent::FocusSearch), window, cx);
        })
        .child(crate::input::render_editable_line(
            &state.projects_query,
            "Find a project",
            search_focused,
            ink,
            theme,
        ))
        .child(crate::motion::presence_w(
            "home-find-clear-in",
            !state.projects_query.is_empty(),
            move |_| {
                cinema::button("home-find-clear", "Clear", &button_theme)
                    .size(ButtonSize::Small)
                    .quiet()
                    .spoken("Clear the search")
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        clear(ShelfEvent::Projects(ProjectsEvent::ClearSearch), window, cx);
                    })
            },
        ));
    let picked = state.projects_filter;
    // The projects of kino's own checks get a choice only when there are any.
    let tests = crate::projects::has_test_projects(state) || picked == ProjectsFilter::Tests;
    let choices: Vec<(ProjectsFilter, &str)> = [
        (ProjectsFilter::Mine, "Yours"),
        (ProjectsFilter::Tests, "Tests"),
        (ProjectsFilter::Trash, "Trash"),
    ]
    .into_iter()
    .filter(|(filter, _)| tests || *filter != ProjectsFilter::Tests)
    .collect();
    let labels = choices.iter().map(|(_, label)| *label);
    let at = choices.iter().position(|(filter, _)| *filter == picked);
    let filters: Vec<ProjectsFilter> = choices.iter().map(|(filter, _)| *filter).collect();
    div()
        .flex()
        .items_center()
        .gap(px(10.0))
        .child(field)
        .child(
            div().w(px(222.0)).child(
                cinema::choice_row(
                    "home-find-filter",
                    "Which projects",
                    labels,
                    at.unwrap_or(0),
                    theme,
                )
                .compact()
                .on_pick(move |picked, window, cx| {
                    if let Some(filter) = filters.get(picked) {
                        send(
                            ShelfEvent::Projects(ProjectsEvent::SetFilter(*filter)),
                            window,
                            cx,
                        );
                    }
                }),
            ),
        )
        .into_any_element()
}

/// `image` filling its box, cut to it and rounded.
fn paint_picture(image: Arc<RenderImage>, radius: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let real = image.size(0);
            let whole =
                crate::motion::cover_bounds(bounds, real.width.0 as f32, real.height.0 as f32);
            window
                .paint_image(
                    bounds,
                    whole,
                    Corners::all(px(radius)),
                    image.clone(),
                    0,
                    false,
                )
                .ok();
        },
    )
    .size_full()
}
