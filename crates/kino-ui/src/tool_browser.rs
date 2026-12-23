//! The studio tools a person can add to a note, and the browser that shows them.
//!
//! The + button in the chat box opens a popover of cards. Each card plays a clip kino made with
//! that tool. A click adds the tool to the note as a chip, a second click takes it off.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    Anchor, App, Bounds, Corners, Div, ElementId, FontWeight, Hsla, PathBuilder, Pixels,
    RenderImage, Role, ScrollHandle, SharedString, Toggled, Window, anchored, canvas, deferred,
    div, point, prelude::*, px,
};
use image::codecs::webp::WebPDecoder;
use image::{AnimationDecoder, Frame};

use crate::components::control_wash;
use crate::drawer::DrawerEvent;
use crate::input::render_editable_line;
use crate::motion::{MotionSpec, entrance, lerp, presence};
use crate::overlays::overlay_glass_sheet;
use crate::state::AppState;
use crate::theme::{BundledFonts, KinoTheme, hexa};

/// One studio tool. This list is the only one: the browser, the chips, the message the agent
/// gets and the Home screen's starters all take their names from it.
pub struct StudioTool {
    pub id: &'static str,
    pub title: &'static str,
    /// What it is for. Search reads it, and so does a screen reader.
    pub about: &'static str,
    /// A short animated WebP made with kino.
    clip: &'static [u8],
    /// The picture the card shows at rest: one frame of the clip.
    still: &'static [u8],
    /// Which frame that is, so a clip starts from the picture already on screen.
    still_frame: usize,
}

macro_rules! tool {
    ($id:literal, $title:literal, $about:literal, $still_frame:literal) => {
        StudioTool {
            id: $id,
            title: $title,
            about: $about,
            clip: include_bytes!(concat!("../assets/studio/", $id, ".webp")),
            still: include_bytes!(concat!("../assets/studio/", $id, ".jpg")),
            still_frame: $still_frame,
        }
    };
}

pub static STUDIO_TOOLS: [StudioTool; 10] = [
    tool!(
        "animation",
        "Animation",
        "3D scenes, vector graphics, icons, characters and hand-drawn ink sketches",
        0
    ),
    tool!(
        "type",
        "Kinetic type",
        "Moving titles and text on the beat",
        17
    ),
    tool!(
        "cutout",
        "Cut-out",
        "Type or graphics behind the subject",
        0
    ),
    tool!("captions", "Captions", "Subtitles, word by word", 6),
    tool!(
        "screen",
        "Screen recording",
        "App demo with zooms and clicks",
        0
    ),
    tool!(
        "chart",
        "Chart",
        "Numbers, data and graphs that animate",
        19
    ),
    tool!(
        "transitions",
        "Transitions",
        "Wipes, fades, and light transitions",
        17
    ),
    tool!("color", "Color grade", "Film color look and grain", 20),
    tool!("backdrop", "Backdrop", "Moving color background", 36),
    tool!(
        "sound",
        "Music and sound",
        "Song, sound effects and cuts on the beat",
        34
    ),
];

pub fn find_tool(id: &str) -> Option<&'static StudioTool> {
    STUDIO_TOOLS.iter().find(|tool| tool.id == id)
}

/// The tools that match every typed word, in list order. No words: all of them.
pub fn matching_tools(query: &str) -> Vec<&'static StudioTool> {
    let query = query.to_lowercase();
    STUDIO_TOOLS
        .iter()
        .filter(|tool| {
            let words = format!("{} {}", tool.title, tool.about).to_lowercase();
            query.split_whitespace().all(|word| words.contains(word))
        })
        .collect()
}

/// The message the agent gets: the added tools by name, then what the person typed.
pub fn message_with_tools(tools: &[String], text: &str) -> String {
    let titles: Vec<&str> = tools
        .iter()
        .filter_map(|id| find_tool(id))
        .map(|tool| tool.title)
        .collect();
    if titles.is_empty() {
        return text.to_string();
    }
    format!("Use: {}. {text}", titles.join(", "))
        .trim_end()
        .to_string()
}

/// Where an arrow key moves the highlighted card. The first press highlights the first card.
/// `None` when the key is not an arrow or nothing is listed.
pub fn move_cursor(
    cursor: Option<usize>,
    key: &str,
    count: usize,
    columns: usize,
) -> Option<usize> {
    if count == 0 || !matches!(key, "left" | "right" | "up" | "down") {
        return None;
    }
    let Some(at) = cursor else { return Some(0) };
    let last = count - 1;
    Some(match key {
        "left" => at.saturating_sub(1),
        "right" => (at + 1).min(last),
        "up" => at.checked_sub(columns).unwrap_or(at),
        _ if at / columns < last / columns => (at + columns).min(last),
        _ => at,
    })
}

// ============================================================================
// Pictures: stills for every card, one moving clip at a time
// ============================================================================

/// How often a playing clip is redrawn (the clips hold 12 pictures a second).
pub const CLIP_STEP: Duration = Duration::from_millis(83);
/// How long the pointer rests on a card before its clip is read, so a sweep across the cards
/// does not read all of them.
pub const CLIP_REST: Duration = Duration::from_millis(90);

thread_local! {
    /// The stills (about 330 KB each), read once the first time the browser opens.
    static STILLS: RefCell<HashMap<&'static str, Arc<RenderImage>>> = RefCell::default();
}

fn still_picture(tool: &'static StudioTool) -> Option<Arc<RenderImage>> {
    if let Some(found) = STILLS.with(|stills| stills.borrow().get(tool.id).cloned()) {
        return Some(found);
    }
    let pixels = image::load_from_memory(tool.still).ok()?.into_rgba8();
    let picture =
        crate::shell::rgba_to_render_image(pixels.width(), pixels.height(), pixels.as_raw())?;
    STILLS.with(|stills| stills.borrow_mut().insert(tool.id, picture.clone()));
    Some(picture)
}

/// A clip read into memory (about 20 MB). The workspace keeps at most one.
pub struct ToolClip {
    pub id: &'static str,
    pub picture: Arc<RenderImage>,
    /// When each frame ends, in milliseconds from the start of the clip.
    ends_ms: Vec<u32>,
    still_frame: usize,
    started: Instant,
}

impl ToolClip {
    /// Reads every frame of a tool's clip. Slow enough to belong on a background thread.
    pub fn read(tool: &'static StudioTool) -> Option<Self> {
        let decoder = WebPDecoder::new(Cursor::new(tool.clip)).ok()?;
        let mut ends_ms = Vec::new();
        let mut frames: smallvec::SmallVec<[Frame; 1]> = smallvec::SmallVec::new();
        let mut end = 0;
        for frame in decoder.into_frames() {
            let frame = frame.ok()?;
            let (numerator, denominator) = frame.delay().numer_denom_ms();
            end += (numerator / denominator.max(1)).max(1);
            ends_ms.push(end);
            let mut pixels = frame.into_buffer();
            // The window draws blue first.
            for pixel in pixels.pixels_mut() {
                pixel.0.swap(0, 2);
            }
            frames.push(Frame::new(pixels));
        }
        if frames.is_empty() {
            return None;
        }
        Some(Self {
            id: tool.id,
            picture: Arc::new(RenderImage::new(frames)),
            still_frame: tool.still_frame.min(ends_ms.len() - 1),
            ends_ms,
            started: crate::motion::now(),
        })
    }

    /// Starts the clip now, from the picture its card already shows.
    pub fn start(mut self) -> Self {
        self.started = crate::motion::now();
        self
    }

    /// Whether the clip came round to its first picture again since this was last asked.
    pub fn came_round(&mut self) -> bool {
        let total = Duration::from_millis(u64::from(self.ends_ms[self.ends_ms.len() - 1]));
        let ended = crate::motion::since(self.started) >= total;
        if ended {
            self.started += total;
        }
        ended
    }

    /// The picture on screen now, alone, so it can fade out once the clip is dropped. `None` when
    /// it is the card's still.
    pub fn stopped_at(&self) -> Option<Arc<RenderImage>> {
        let (frame, _) = self.at(crate::motion::since(self.started));
        if frame == self.still_frame {
            return None;
        }
        let size = self.picture.size(frame);
        let pixels = self.picture.as_bytes(frame)?.to_vec();
        crate::shell::bgra_to_render_image(size.width.0 as u32, size.height.0 as u32, pixels)
    }

    /// The frame to draw after `elapsed` of playing, and how far through the clip that is.
    fn at(&self, elapsed: Duration) -> (usize, f32) {
        let total = self.ends_ms[self.ends_ms.len() - 1];
        let offset = match self.still_frame {
            0 => 0,
            frame => self.ends_ms[frame - 1],
        };
        let now = ((elapsed.as_millis() as u64 + u64::from(offset)) % u64::from(total)) as u32;
        let frame = self.ends_ms.partition_point(|end| *end <= now);
        (frame, now as f32 / total as f32)
    }

    pub fn now(&self) -> ClipFrame {
        let (frame, progress) = self.at(crate::motion::since(self.started));
        ClipFrame {
            id: self.id,
            picture: self.picture.clone(),
            frame,
            progress,
        }
    }
}

/// What a playing card draws in this pass.
#[derive(Clone, Debug)]
pub struct ClipFrame {
    id: &'static str,
    picture: Arc<RenderImage>,
    frame: usize,
    progress: f32,
}

/// A tool's picture filling its `relative` parent and cut to it: the playing clip when `clip` is
/// this tool's, else its still.
pub(crate) fn tool_picture(
    tool: &'static StudioTool,
    clip: Option<&ClipFrame>,
    radius: f32,
) -> impl IntoElement + use<> {
    let shown = match clip.filter(|clip| clip.id == tool.id) {
        Some(clip) => Some((clip.picture.clone(), clip.frame)),
        None => still_picture(tool).map(|still| (still, 0)),
    };
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let Some((picture, frame)) = shown else {
                return;
            };
            let size = picture.size(frame);
            let whole =
                crate::motion::cover_bounds(bounds, size.width.0 as f32, size.height.0 as f32);
            let corners = Corners::all(px(radius));
            let _ = window.paint_image(bounds, whole, corners, picture, frame, false);
        },
    )
    .absolute()
    .inset_0()
}

/// Draws one frame of a picture over the whole element.
pub(crate) fn frame_picture(
    picture: Arc<RenderImage>,
    frame: usize,
    radius: f32,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let corners = Corners::all(px(radius));
            let _ = window.paint_image(bounds, bounds, corners, picture, frame, false);
        },
    )
    .absolute()
    .inset_0()
}

// ============================================================================
// The browser
// ============================================================================

const BROWSER_W: f32 = 820.0;
const BROWSER_H: f32 = 486.0;
const SEARCH_H: f32 = 48.0;
/// Space around the cards, and between them.
const PAD: f32 = 10.0;
const GAP: f32 = 7.0;
/// The ring of an added card and the gap inside it. Every card keeps this room, so adding one
/// moves nothing.
const RING: f32 = 2.0;
const RING_GAP: f32 = 2.0;
const CLIP_RADIUS: f32 = 8.0;

/// Width and height of the browser in a window. It leaves room for the chat box under it.
fn browser_size(window: (f32, f32)) -> (f32, f32) {
    (
        BROWSER_W.min(window.0 - 32.0).max(260.0),
        BROWSER_H.min(window.1 - 210.0).max(220.0),
    )
}

/// How many cards sit side by side.
pub fn browser_columns(window: (f32, f32)) -> usize {
    match browser_size(window).0 {
        w if w >= 720.0 => 4,
        w if w >= 480.0 => 3,
        _ => 2,
    }
}

/// What the browser shows in this pass.
#[derive(Clone, Debug)]
pub struct BrowserView {
    pub open: bool,
    pub query: String,
    pub search_focused: bool,
    pub added: Vec<String>,
    /// The card the arrow keys are on.
    pub cursor: Option<usize>,
    pub hovered: Option<&'static str>,
    pub clip: Option<ClipFrame>,
    pub scroll: Option<ScrollHandle>,
    pub window: (f32, f32),
}

impl BrowserView {
    /// The browser as the state says, with nothing hovered or playing.
    pub fn at_rest(state: &AppState) -> Self {
        Self {
            open: state.tools_open,
            query: state.tool_query.clone(),
            search_focused: false,
            added: state.chat_tools.clone(),
            cursor: None,
            hovered: None,
            clip: None,
            scroll: None,
            window: (1440.0, 900.0),
        }
    }
}

/// The browser, hung above its `relative` parent (the chat box) and lined up with the parent's
/// right edge less `inset`. It draws over the whole window, not just the side panel.
pub fn render_tool_browser<F>(
    view: BrowserView,
    inset: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> impl IntoElement
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let theme = *theme;
    let fonts = fonts.clone();
    presence("tool-browser", view.open, move |t| {
        let sheet = browser_sheet(view, &theme, &fonts, on_event).opacity(t);
        div().absolute().top_0().right(px(inset)).child(
            deferred(
                anchored()
                    .anchor(Anchor::BottomRight)
                    .offset(point(px(0.0), px(lerp(MotionSpec::ITEM_RISE_PX, 0.0, t))))
                    .snap_to_window_with_margin(px(8.0))
                    .child(sheet),
            )
            .with_priority(1),
        )
    })
}

fn browser_sheet<F>(
    view: BrowserView,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> gpui::Stateful<Div>
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let (width, height) = browser_size(view.window);
    let columns = browser_columns(view.window);
    let card_w = (width - 2.0 * PAD - GAP * (columns - 1) as f32) / columns as f32;
    let tools = matching_tools(&view.query);

    let on_close = on_event.clone();
    let on_focus = on_event.clone();
    let search = div()
        .id("tool-search")
        .role(Role::SearchInput)
        .aria_label("Search tools")
        .w_full()
        .h(px(SEARCH_H))
        .flex_shrink_0()
        .px(px(18.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .cursor_text()
        .on_click(move |_, window, cx| on_focus(DrawerEvent::FocusToolSearch, window, cx))
        .child(search_mark(theme.fg1))
        .child(render_editable_line(
            &view.query,
            "Search tools",
            view.search_focused,
            theme.fg1,
            theme,
        ));

    let mut cards = div()
        .id("tool-browser-scroll")
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .overflow_y_scroll()
        .when_some(view.scroll.as_ref(), |cards, scroll| {
            cards.track_scroll(scroll)
        })
        .px(px(PAD))
        .pb(px(PAD))
        .flex()
        .flex_col()
        .gap(px(10.0));
    if tools.is_empty() {
        cards = cards.child(
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.5))
                .text_color(theme.fg1)
                .child(format!("No tool matches \"{}\".", view.query.trim())),
        );
    }
    for (row_index, row_tools) in tools.chunks(columns).enumerate() {
        let mut row = div().flex().flex_row().flex_shrink_0().gap(px(GAP));
        for (column, tool) in row_tools.iter().enumerate() {
            let under_cursor = view.cursor == Some(row_index * columns + column);
            row = row.child(tool_card(
                tool,
                CardState {
                    width: card_w,
                    added: view.added.iter().any(|id| id == tool.id),
                    under_cursor,
                    hovered: view.hovered == Some(tool.id),
                    clip: view.clip.clone().filter(|clip| clip.id == tool.id),
                },
                theme,
                fonts,
                on_event.clone(),
            ));
        }
        cards = cards.child(row);
    }

    overlay_glass_sheet(theme, 18.0, 0.0)
        .id("tool-browser")
        .role(Role::Group)
        .aria_label("Tools")
        .occlude()
        .on_mouse_down_out(move |_, window, cx| on_close(DrawerEvent::CloseTools, window, cx))
        .w(px(width))
        .h(px(height))
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(search)
        .child(cards)
}

/// A tool as a button: a click adds it or takes it off, the pointer over it plays its clip.
pub(crate) fn tool_button<F>(
    id: impl Into<ElementId>,
    tool: &'static StudioTool,
    picked: bool,
    under_cursor: bool,
    on_event: F,
) -> gpui::Stateful<Div>
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let on_hover = on_event.clone();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(tool.title)
        .aria_description(tool.about)
        .aria_toggled(if picked {
            Toggled::True
        } else {
            Toggled::False
        })
        .when(under_cursor, |el| el.aria_active_descendant())
        .cursor_pointer()
        .on_hover(move |over, window, cx| {
            on_hover(DrawerEvent::HoverTool(tool.id, *over), window, cx);
        })
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_event(DrawerEvent::ToggleTool(tool.id), window, cx);
        })
}

struct CardState {
    width: f32,
    added: bool,
    under_cursor: bool,
    hovered: bool,
    clip: Option<ClipFrame>,
}

fn tool_card<F>(
    tool: &'static StudioTool,
    card: CardState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> gpui::Stateful<Div>
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let picture_w = card.width - 2.0 * (RING + RING_GAP);
    let (ink, paper) = (theme.fg0, theme.bg0);
    let ring = if card.added {
        ink
    } else {
        crate::cinema::rest_glow(theme)
    };

    let mut picture = div()
        .relative()
        .w(px(picture_w))
        .h(px((picture_w * 9.0 / 16.0).round()))
        .rounded(px(CLIP_RADIUS))
        .bg(theme.well);
    picture = match &card.clip {
        Some(clip) => picture.child(frame_picture(clip.picture.clone(), clip.frame, CLIP_RADIUS)),
        None => picture.when_some(still_picture(tool), |picture, still| {
            picture.child(frame_picture(still, 0, CLIP_RADIUS))
        }),
    };
    if let Some(clip) = &card.clip {
        // How far through the clip is. Inset, so it clears the rounded corners.
        picture = picture.child(
            div()
                .absolute()
                .left(px(CLIP_RADIUS))
                .bottom(px(5.0))
                .h(px(2.0))
                .w(px((picture_w - 2.0 * CLIP_RADIUS) * clip.progress))
                .rounded(px(1.0))
                .bg(gpui::white()),
        );
    }
    let added = card.added;
    let badge_shown = added || card.hovered || card.under_cursor;
    picture = picture.child(presence(
        ("tool-badge", tool_index(tool)),
        badge_shown,
        move |t| {
            let (fill, mark) = if added {
                (ink, paper)
            } else {
                (hexa(0x000000a8), gpui::white())
            };
            div()
                .absolute()
                .top(px(7.0))
                .right(px(7.0))
                .size(px(24.0))
                .rounded_full()
                .bg(fill)
                .opacity(t)
                .flex()
                .items_center()
                .justify_center()
                .child(if added {
                    check_mark(mark)
                } else {
                    plus_mark(mark)
                })
        },
    ));

    tool_button(tool.id, tool, added, card.under_cursor, on_event)
        .w(px(card.width))
        .flex()
        .flex_col()
        .gap(px(5.0))
        // The ring is always drawn (so the picture never moves); its color fades in and out.
        .child(crate::motion::tween_on(
            SharedString::from(format!("tool-ring-{}", tool.id)),
            card.added || card.under_cursor,
            move |t| {
                div()
                    .p(px(RING_GAP))
                    .border_2()
                    .border_color(ring.opacity(ring.a * t))
                    .rounded(px(CLIP_RADIUS + RING + RING_GAP))
                    .child(picture)
            },
        ))
        .child(
            div()
                .px(px(RING + RING_GAP + 2.0))
                .font_family(fonts.display.clone())
                .text_size(px(13.0))
                .line_height(px(18.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.fg0)
                .whitespace_nowrap()
                .child(tool.title),
        )
}

fn tool_index(tool: &StudioTool) -> usize {
    STUDIO_TOOLS
        .iter()
        .position(|other| other.id == tool.id)
        .unwrap_or(0)
}

// ============================================================================
// Chips in the chat box
// ============================================================================

/// The added tools, as chips that wrap above the typed note. Each × takes one off.
pub fn render_tool_chips<F>(
    added: &[String],
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> impl IntoElement
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let mut chips = div()
        .id("chat-tools")
        .w_full()
        .max_h(px(104.0))
        .overflow_y_scroll()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap(px(6.0));
    for tool in added.iter().filter_map(|id| find_tool(id)) {
        let on_remove = on_event.clone();
        let chip = div()
            .h(px(28.0))
            .pl(px(4.0))
            .pr(px(3.0))
            .rounded(px(7.0))
            .bg(theme.fg0.opacity(0.07))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(7.0))
            .child(
                div()
                    .relative()
                    .w(px(32.0))
                    .h(px(20.0))
                    .rounded(px(4.0))
                    .overflow_hidden()
                    .when_some(still_picture(tool), |el, still| {
                        el.child(frame_picture(still, 0, 4.0))
                    }),
            )
            .child(
                div()
                    .font_family(fonts.ui_sans.clone())
                    .text_size(px(13.0))
                    .text_color(theme.fg0)
                    .whitespace_nowrap()
                    .child(tool.title),
            )
            .child(
                div()
                    .id(SharedString::from(format!("chat-tool-remove-{}", tool.id)))
                    .role(Role::Button)
                    .aria_label(format!("Remove {}", tool.title))
                    .relative()
                    .size(px(22.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .child(control_wash(6.0, false, theme))
                    .on_click(move |_, window, cx| {
                        on_remove(DrawerEvent::ToggleTool(tool.id), window, cx);
                    })
                    .child(cross_mark(theme.fg1)),
            );
        chips = chips.child(
            entrance(SharedString::from(format!("chat-tool-{}", tool.id)), chip)
                .duration(MotionSpec::ITEM_ENTER)
                .rise(MotionSpec::ITEM_RISE_PX),
        );
    }
    chips
}

// ============================================================================
// Marks
// ============================================================================

/// Draws line segments on a square of `side`, given as fractions of that square.
fn stroke_mark(side: f32, lines: &'static [&'static [(f32, f32)]], color: Hsla) -> Div {
    div().size(px(side)).child(
        canvas(
            |_, _, _| (),
            move |bounds: Bounds<Pixels>, (), window, _| {
                for line in lines {
                    let mut path = PathBuilder::stroke(px(1.5));
                    for (index, (x, y)) in line.iter().enumerate() {
                        let at = point(
                            bounds.origin.x + px(x * side),
                            bounds.origin.y + px(y * side),
                        );
                        if index == 0 {
                            path.move_to(at);
                        } else {
                            path.line_to(at);
                        }
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color);
                    }
                }
            },
        )
        .size_full(),
    )
}

pub(crate) fn check_mark(color: Hsla) -> Div {
    stroke_mark(12.0, &[&[(0.1, 0.54), (0.38, 0.8), (0.9, 0.22)]], color)
}

fn plus_mark(color: Hsla) -> Div {
    stroke_mark(
        12.0,
        &[&[(0.5, 0.08), (0.5, 0.92)], &[(0.08, 0.5), (0.92, 0.5)]],
        color,
    )
}

fn cross_mark(color: Hsla) -> Div {
    stroke_mark(
        9.0,
        &[&[(0.08, 0.08), (0.92, 0.92)], &[(0.92, 0.08), (0.08, 0.92)]],
        color,
    )
}

fn search_mark(color: Hsla) -> Div {
    div()
        .relative()
        .flex_shrink_0()
        .size(px(14.0))
        .child(
            div()
                .absolute()
                .size(px(11.0))
                .rounded_full()
                .border_1()
                .border_color(color),
        )
        .child(div().absolute().inset_0().child(stroke_mark(
            14.0,
            &[&[(0.69, 0.69), (0.98, 0.98)]],
            color,
        )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_has_a_still_and_a_moving_clip() {
        for tool in &STUDIO_TOOLS {
            assert!(still_picture(tool).is_some(), "{} still", tool.id);
            let clip = ToolClip::read(tool).unwrap_or_else(|| panic!("{} clip", tool.id));
            assert!(clip.ends_ms.len() > 10, "{} moves", tool.id);
            // The clip starts on the picture the card shows at rest, and loops.
            assert_eq!(clip.at(Duration::ZERO).0, tool.still_frame, "{}", tool.id);
            let (frame, progress) = clip.at(Duration::from_secs(60));
            assert!(frame < clip.ends_ms.len() && progress < 1.0);
        }
        let bytes: usize = STUDIO_TOOLS
            .iter()
            .map(|tool| tool.clip.len() + tool.still.len())
            .sum();
        assert!(bytes < 3_000_000, "clips in the app: {bytes} bytes");
    }

    #[test]
    fn search_reads_names_and_uses() {
        assert_eq!(matching_tools("  ").len(), STUDIO_TOOLS.len());
        let ids = |query| -> Vec<&str> { matching_tools(query).iter().map(|t| t.id).collect() };
        assert_eq!(ids("CUT-out"), ["cutout"]);
        assert_eq!(ids("data"), ["chart"]);
        assert_eq!(ids("zoom app"), ["screen"]);
        for old_name in ["3d", "vector", "hand-drawn", "ink"] {
            assert_eq!(ids(old_name), ["animation"]);
        }
        assert!(ids("spreadsheet").is_empty());
    }

    #[test]
    fn the_message_names_the_added_tools_first() {
        let tools = ["animation".to_string(), "chart".to_string()];
        assert_eq!(
            message_with_tools(&tools, "for the opening"),
            "Use: Animation, Chart. for the opening"
        );
        assert_eq!(message_with_tools(&tools, ""), "Use: Animation, Chart.");
        assert_eq!(message_with_tools(&[], "hello"), "hello");
    }

    #[test]
    fn arrows_walk_the_grid_and_stop_at_its_edges() {
        assert_eq!(move_cursor(None, "down", 12, 4), Some(0));
        assert_eq!(move_cursor(Some(0), "left", 12, 4), Some(0));
        assert_eq!(move_cursor(Some(1), "down", 12, 4), Some(5));
        assert_eq!(move_cursor(Some(9), "down", 12, 4), Some(9));
        assert_eq!(move_cursor(Some(2), "down", 5, 4), Some(4));
        assert_eq!(move_cursor(Some(5), "up", 12, 4), Some(1));
        assert_eq!(move_cursor(Some(0), "right", 0, 4), None);
        assert_eq!(move_cursor(Some(3), "a", 12, 4), None);
    }
}
