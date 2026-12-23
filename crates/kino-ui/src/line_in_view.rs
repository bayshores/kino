//! One line of typed text that slides sideways in its box, so the caret stays in view.

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, TextLayout, Window, point, px, relative,
};

/// Room for the caret after the last letter.
const CARET_ROOM: f32 = 3.0;

pub struct LineInView {
    id: ElementId,
    text: TextLayout,
    at: usize,
    line: AnyElement,
}

/// `line` paints `text`; the letter at `at` stays in view.
pub fn line_in_view(
    id: impl Into<ElementId>,
    text: TextLayout,
    at: usize,
    line: impl IntoElement,
) -> LineInView {
    LineInView {
        id: id.into(),
        text,
        at,
        line: line.into_any_element(),
    }
}

/// How far the line has to slide: no further than needed, and never past its last letter.
fn slide(before: f32, caret: f32, line_w: f32, room: f32) -> f32 {
    let room = (room - CARET_ROOM).max(0.0);
    let furthest = (line_w - room).max(0.0);
    let caret_seen = before.clamp((caret - room).max(0.0), caret.max(0.0));
    caret_seen.min(furthest)
}

impl Element for LineInView {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let line = self.line.request_layout(window, cx);
        let mut style = gpui::Style::default();
        style.size.width = relative(1.0).into();
        (window.request_layout(style, [line], cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let line = self.text.line_layout_for_index(self.at);
        let (caret, line_w) = line.map_or((0.0, 0.0), |line| {
            let line = &line.unwrapped_layout;
            (f32::from(line.x_for_index(self.at)), f32::from(line.width))
        });
        let room = f32::from(bounds.size.width);
        let by = id.map_or(0.0, |id| {
            window.with_element_state(id, |before: Option<f32>, _| {
                let by = slide(before.unwrap_or(0.0), caret, line_w, room);
                (by, by)
            })
        });
        window.with_element_offset(point(px(-by), px(0.0)), |window| {
            self.line.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _layout: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.line.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::slide;

    #[test]
    fn a_long_line_slides_only_as_far_as_the_caret_needs() {
        // It fits: it never moves.
        assert_eq!(slide(0.0, 80.0, 80.0, 103.0), 0.0);
        // The caret is after the last letter of a line 300 wide.
        assert_eq!(slide(0.0, 300.0, 300.0, 103.0), 200.0);
        // Back inside the part that is seen, the line stays.
        assert_eq!(slide(200.0, 250.0, 300.0, 103.0), 200.0);
        assert_eq!(slide(200.0, 40.0, 300.0, 103.0), 40.0);
        // Letters were deleted at the end.
        assert_eq!(slide(200.0, 150.0, 150.0, 103.0), 50.0);
    }
}
