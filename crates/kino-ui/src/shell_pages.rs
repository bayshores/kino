//! Going from one page to another, as one move that can turn around at any moment.
//!
//! The page that was left stays as a picture of the last drawn frame, which fades over the new
//! page. A picture takes no clicks and has no controls, so the new page works from its first
//! frame. When a video opens, its card picture lifts out of that frame and flies into the stage;
//! going back flies it into its card again. A click in the middle photographs the window as it is
//! and sends the flying picture on from where it is, at the speed it has.

use std::sync::Arc;
use std::time::Instant;

use gpui::{AnyElement, Bounds, Context, Pixels, RenderImage, Window, canvas, div, prelude::*, px};

use super::{KinoWorkspaceView, rgba_to_render_image};
use crate::motion::{self, MotionSpec, SoftRect, SoftValue};
use crate::projects::{cached_poster, card_picture_key};
use crate::stage::{FILM_CORNER, picture_rect};
use crate::state::{AppScreen, AppState, DrawerTab, SettingsSection, StageMode};
use crate::theme::{KinoTheme, ThemeMode};

/// What opens a video, said by the click and used by the next frame.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Opening {
    /// Its card: the picture is where the card was drawn.
    Card,
    /// A menu row: its picture grows from the pointer when no card of it is on screen.
    Menu,
    /// START on Home, with the prompt. There is no picture yet; the prompt flies.
    New(String),
}

/// The `motion::remember_place` key of Home's prompt box: a new video's prompt flies out of it.
pub const HOME_PROMPT_PLACE: &str = "home-prompt";

/// How far the timeline (and, a little further, the side panel) slides in from its edge as
/// a video opens.
pub(super) const PANEL_SETTLE_PX: f32 = 28.0;

/// Size of the rectangle a video grows out of when its card is not on screen (a menu row).
pub(super) const POINTER_GROW_W: f32 = 240.0;
pub(super) const POINTER_GROW_H: f32 = 135.0;

/// The corner radius of a card picture, which the flying picture trades for the stage's on the way there.
const CARD_RADIUS: f32 = 10.0;
/// Frames a flying picture waits for its card to be laid out before it fades where it is.
const CARD_WAIT_FRAMES: u8 = 3;

/// The move from one page to another. The view has one only while it runs.
pub(super) struct PageMove {
    /// The window as it was drawn last, over the new page. `None` when it could not be taken
    /// (a window without a renderer): the new page fades in instead.
    still: Option<Arc<RenderImage>>,
    /// Its opacity.
    still_left: SoftValue,
    film: Option<Film>,
    note: Option<Note>,
    /// A video opens from Home or the videos page: the timeline and the side panel slide in.
    opens: bool,
    drawn: u8,
    /// When the second frame was drawn; a slow first one takes nothing from the move.
    since: Option<Instant>,
    /// The last frame of the move was drawn; the next one has no trace of it.
    over: bool,
}

/// What the stage showed when it was drawn last: whose video, where, and its picture.
#[derive(Clone)]
pub(super) struct StageFilm {
    project: String,
    place: Bounds<Pixels>,
    picture: Arc<RenderImage>,
}

/// A video's picture on its way between its card and the stage.
struct Film {
    project: String,
    to_stage: bool,
    place: SoftRect,
    /// Where it was drawn last.
    shown: Bounds<Pixels>,
    /// The part of the still it was lifted out of. The still is not drawn there.
    hole: Bounds<Pixels>,
    /// The stage's own picture, without the window buttons or a menu the still shows over it.
    clean: Option<Arc<RenderImage>>,
    /// How much of its look from the page that was left it still has.
    old_look: SoftValue,
    radius: SoftValue,
    /// Its opacity: it fades once what it flew to shows, or when there is nothing to fly to.
    here: SoftValue,
    waited: u8,
    over: bool,
}

/// A new video's prompt on its way from Home's prompt box to its bubble in the side panel.
struct Note {
    text: String,
    from: Bounds<Pixels>,
    /// How far it is (0 to 1), and its opacity.
    way: SoftValue,
    here: SoftValue,
    waited: u8,
}

/// Where a video's picture starts from without a card on screen: a small 16:9 frame at the
/// pointer, inside the window.
pub(super) fn pointer_rect(
    pointer: gpui::Point<Pixels>,
    (viewport_w, viewport_h): (f32, f32),
) -> Bounds<Pixels> {
    let w = POINTER_GROW_W.min(viewport_w);
    let h = POINTER_GROW_H.min(viewport_h);
    let x = (f32::from(pointer.x) - w * 0.5).clamp(0.0, viewport_w - w);
    let y = (f32::from(pointer.y) - h * 0.5).clamp(0.0, viewport_h - h);
    Bounds {
        origin: gpui::point(px(x), px(y)),
        size: gpui::size(px(w), px(h)),
    }
}

/// The screen without its section: moving between Settings sections
/// animates only the changed pane (`motion::entrance`), not the whole page.
pub(super) fn page_of(screen: AppScreen) -> AppScreen {
    match screen {
        AppScreen::Settings(_) => AppScreen::Settings(SettingsSection::General),
        other => other,
    }
}

/// What `sync_page_change` compares: the page, and whether it is Home. The stage's other modes are
/// one page, so a question that opens or closes does not fade the video out and in.
pub(super) fn page_key_of(state: &AppState) -> (AppScreen, bool) {
    (
        page_of(state.screen),
        state.stage_mode == StageMode::NewVideo,
    )
}

/// Everything that changes the window's layout or its colors at once. What only adds a line, such
/// as a new message, fades in by itself.
#[derive(Clone, PartialEq)]
pub(super) struct Look {
    flags: [bool; 11],
    screen: AppScreen,
    mode: StageMode,
    tab: DrawerTab,
    theme: ThemeMode,
    question: Option<String>,
}

impl Look {
    fn of(state: &AppState) -> Self {
        Self {
            flags: [
                state.drawer_open,
                state.drawer_idle_rail && !state.drawer_pinned,
                state.timeline_open,
                state.timeline_ready(),
                super::film::film_grown(state),
                state.voice.active_render.is_some(),
                state.render_done.is_some(),
                state.tools_open,
                state.home_vault_open,
                state.recorder_popover_open,
                state.recording || state.recorder_snapshot.active,
            ],
            screen: state.screen,
            mode: state.stage_mode,
            tab: state.drawer_tab,
            theme: state.settings.theme_mode,
            question: (state.decision.as_ref()).map(|decision| decision.question.clone()),
        }
    }
}

fn is_editor(page: (AppScreen, bool)) -> bool {
    page.0 == AppScreen::YourVideo && !page.1
}

/// Home and the videos page: the pages with cards.
fn has_cards(page: (AppScreen, bool)) -> bool {
    page.0 == AppScreen::Projects || (page.0 == AppScreen::YourVideo && page.1)
}

/// The window as it was drawn last.
fn last_frame(window: &Window) -> Option<Arc<RenderImage>> {
    let frame = window.render_to_image().ok()?;
    rgba_to_render_image(frame.width(), frame.height(), frame.as_raw())
}

/// `rect` grown to whole points, so the pieces of the still around it meet without a seam.
fn whole_points(rect: Bounds<Pixels>) -> Bounds<Pixels> {
    let (left, top) = (rect.left().floor(), rect.top().floor());
    Bounds {
        origin: gpui::point(left, top),
        size: gpui::size(rect.right().ceil() - left, rect.bottom().ceil() - top),
    }
}

/// `whole` without `hole`, as up to four rectangles.
fn around(whole: Bounds<Pixels>, hole: Bounds<Pixels>) -> Vec<Bounds<Pixels>> {
    let hole = hole.intersect(&whole);
    if hole.size.width <= px(0.0) || hole.size.height <= px(0.0) {
        return vec![whole];
    }
    let rect = |left: Pixels, top: Pixels, right: Pixels, bottom: Pixels| Bounds {
        origin: gpui::point(left, top),
        size: gpui::size(right - left, bottom - top),
    };
    [
        rect(whole.left(), whole.top(), whole.right(), hole.top()),
        rect(whole.left(), hole.bottom(), whole.right(), whole.bottom()),
        rect(whole.left(), hole.top(), hole.left(), hole.bottom()),
        rect(hole.right(), hole.top(), whole.right(), hole.bottom()),
    ]
    .into_iter()
    .filter(|part| part.size.width > px(0.0) && part.size.height > px(0.0))
    .collect()
}

fn apart(a: Bounds<Pixels>, b: Bounds<Pixels>) -> f32 {
    [
        a.left() - b.left(),
        a.top() - b.top(),
        a.right() - b.right(),
        a.bottom() - b.bottom(),
    ]
    .into_iter()
    .map(|side| f32::from(side).abs())
    .fold(0.0, f32::max)
}

impl Film {
    fn new(project: String, to_stage: bool, from: Bounds<Pixels>, turned: Option<Film>) -> Self {
        let now = motion::now();
        let hole = whole_points(from);
        let (start, radius) = if to_stage {
            (CARD_RADIUS, FILM_CORNER)
        } else {
            (FILM_CORNER, CARD_RADIUS)
        };
        let mut film = Film {
            project,
            to_stage,
            place: SoftRect::new(hole, MotionSpec::TRAVEL),
            shown: hole,
            hole,
            clean: None,
            old_look: SoftValue::fade(1.0, MotionSpec::TRAVEL),
            radius: SoftValue::new(start, MotionSpec::TRAVEL),
            here: SoftValue::fade(1.0, MotionSpec::LEAVE),
            waited: 0,
            over: false,
        };
        if let Some(turned) = turned {
            // Same picture, sent back mid-flight: it keeps its place and its speed.
            film.place = turned.place;
            film.radius = turned.radius;
        }
        film.old_look.set(0.0, now);
        film.radius.set(radius, now);
        film
    }

    /// Gives back the graphics memory of the stage picture it carried. Whoever still shows that
    /// picture loads it again.
    fn let_go(self, window: &mut Window, cx: &mut Context<KinoWorkspaceView>) {
        if let Some(clean) = self.clean {
            cx.drop_image(clean, Some(window));
        }
    }

    /// The place it flies to has to stay empty until it is there.
    fn holds_its_place(&self) -> bool {
        self.here.target() > 0.0
    }
}

impl KinoWorkspaceView {
    /// Starts the page and view transitions whenever the screen, filter or drawer tab
    /// changed since the last frame. `viewport` is the window's width and height. Call it before
    /// anything of the new frame is laid out.
    pub(super) fn sync_page_change(
        &mut self,
        viewport: (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        motion::next_place_frame();
        if self.page_move.as_ref().is_some_and(|page| page.over) {
            self.end_page_move(window, cx);
        } else if let Some(page) = &mut self.page_move
            && let Some(film) = page.film.take_if(|film| film.over)
        {
            film.let_go(window, cx);
        }

        let opening = self.page_opening.take();
        let page_key = page_key_of(&self.state);
        let subview_key = (
            self.state.drawer_tab,
            self.state.projects_filter,
            self.state.projects_trash_tab,
        );
        let old_subview = std::mem::replace(&mut self.last_subview_key, subview_key);
        if subview_key.0 != old_subview.0 {
            self.drawer_reveal.trigger();
        }
        let list_changed = page_key.0 == AppScreen::Projects
            && (subview_key.1, subview_key.2) != (old_subview.1, old_subview.2);
        if page_key != self.last_page_key || opening.is_some() || list_changed {
            let left = std::mem::replace(&mut self.last_page_key, page_key);
            self.begin_page_move(left, page_key, opening, viewport, window, cx);
        }
        self.dissolve_while_reduced(window, cx);

        let mut away = Vec::new();
        if let Some(page) = &self.page_move {
            if let Some(film) = page.film.as_ref()
                && !film.to_stage
                && film.holds_its_place()
            {
                away.push((card_picture_key(&film.project), 0.0));
            }
            if let Some(note) = &page.note {
                let here = note.here.value_at(motion::now()).clamp(0.0, 1.0);
                let landing = note.here.target() == 0.0;
                away.push((
                    motion::FIRST_BUBBLE_PLACE.to_string(),
                    if landing { 1.0 - here } else { 0.0 },
                ));
            }
        }
        motion::hide_places(away);
    }

    /// With Reduce Motion nothing travels, so what the window showed fades over what it shows
    /// now, for `REDUCED_FADE`. Without it every part has a move of its own.
    fn dissolve_while_reduced(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.state.settings.reduce_motion {
            self.last_look = None;
            return;
        }
        let look = Look::of(&self.state);
        let changed = self.last_look.replace(look.clone());
        if changed.is_none_or(|before| before == look) || self.page_move.is_some() {
            return;
        }
        let Some(still) = last_frame(window) else {
            return;
        };
        let mut still_left = SoftValue::fade(1.0, MotionSpec::REVEAL);
        still_left.set(0.0, motion::now());
        self.page_move = Some(PageMove {
            still: Some(still),
            still_left,
            film: None,
            note: None,
            opens: false,
            drawn: 0,
            since: None,
            over: false,
        });
        cx.notify();
    }

    /// The move's pictures go back to the graphics chip and every place shows its own again.
    fn end_page_move(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self.page_move.take() else {
            return;
        };
        if let Some(film) = page.film {
            film.let_go(window, cx);
        }
        if let Some(still) = page.still {
            cx.drop_image(still, Some(window));
        }
    }

    fn begin_page_move(
        &mut self,
        left: (AppScreen, bool),
        page: (AppScreen, bool),
        opening: Option<Opening>,
        viewport: (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = motion::now();
        let reduce_motion = self.state.settings.reduce_motion;
        let still = last_frame(window);
        let mut turned = self
            .page_move
            .as_mut()
            .and_then(|old| old.film.take_if(|film| film.holds_its_place()));
        if let Some(clean) = turned.as_mut().and_then(|film| film.clean.take()) {
            cx.drop_image(clean, Some(window));
        }
        self.end_page_move(window, cx);

        // The panels take their places at once, so the picture flies to where the stage stays.
        if is_editor(page) {
            let rail = self.state.drawer_idle_rail && !self.state.drawer_pinned;
            self.last_drawer_state = (self.state.drawer_open, rail);
            self.drawer_width_anim.snap(0.0);
            self.last_timeline_open = self.state.timeline_open;
            self.timeline_height_anim.snap(0.0);
        }

        // Home comes in as it is: its pictures do not travel once more.
        if page.1 {
            let open = self.state.home_vault_open;
            self.home_line.snap(if open { 1.0 } else { 0.0 });
            self.home_shelf.settle(open);
        }

        let flies = still.is_some() && !reduce_motion;
        let opens = is_editor(page) && has_cards(left) && !reduce_motion;
        let film = if flies && !matches!(opening, Some(Opening::New(_))) {
            self.plan_film(left, page, opening.as_ref(), turned, viewport, window)
        } else {
            None
        };
        let note = match opening {
            Some(Opening::New(text)) if opens && !text.is_empty() => {
                motion::place_on_screen(HOME_PROMPT_PLACE).map(|from| {
                    let mut note = Note {
                        text,
                        from,
                        way: SoftValue::new(0.0, MotionSpec::TRAVEL),
                        here: SoftValue::fade(0.0, MotionSpec::HOVER),
                        waited: 0,
                    };
                    note.here.set(1.0, now);
                    note
                })
            }
            _ => None,
        };
        let mut still_left = SoftValue::fade(1.0, MotionSpec::REVEAL);
        still_left.set(0.0, now);
        self.page_move = Some(PageMove {
            still,
            still_left,
            film,
            note,
            opens,
            drawn: 0,
            since: None,
            over: false,
        });
    }

    /// The picture that flies in this move: from a card (or the pointer) to the stage, or from
    /// the stage to its card. `turned` is the one that was still in the air.
    fn plan_film(
        &self,
        left: (AppScreen, bool),
        page: (AppScreen, bool),
        opening: Option<&Opening>,
        turned: Option<Film>,
        viewport: (f32, f32),
        window: &Window,
    ) -> Option<Film> {
        let to_stage = is_editor(page);
        if !to_stage && !has_cards(page) {
            return None;
        }
        // Going back, the picture is the one the stage showed, whatever is picked by now.
        let on_stage = self.stage_film.clone().filter(|_| is_editor(left));
        let project = if to_stage {
            self.state.project.id.clone()
        } else {
            match (&turned, &on_stage) {
                (Some(turned), _) => turned.project.clone(),
                (None, Some(on_stage)) => on_stage.project.clone(),
                (None, None) => return None,
            }
        };
        if let Some(turned) = turned.filter(|film| film.project == project) {
            let shown = turned.shown;
            return Some(Film::new(project, to_stage, shown, Some(turned)));
        }
        if !to_stage {
            let on_stage = on_stage?;
            let mut film = Film::new(project, false, on_stage.place, None);
            film.clean = Some(on_stage.picture);
            return Some(film);
        }
        let from = if !has_cards(left) || cached_poster(&project).is_none() {
            return None;
        } else {
            let window_rect = Bounds {
                origin: gpui::point(px(0.0), px(0.0)),
                size: gpui::size(px(viewport.0), px(viewport.1)),
            };
            let card = super::home::poster_place(&project)
                .filter(|card| window_rect.contains(&card.center()));
            match (card, opening) {
                (Some(card), _) => card,
                (None, Some(Opening::Menu)) => pointer_rect(window.mouse_position(), viewport),
                _ => return None,
            }
        };
        Some(Film::new(project, to_stage, from, None))
    }

    /// This frame began a move, and its picture shows the window as it was.
    pub(super) fn old_page_just_taken(&self) -> bool {
        (self.page_move.as_ref()).is_some_and(|page| page.drawn == 0 && page.still.is_some())
    }

    /// The stage's picture is still in the air (`StageOptions::picture_away`).
    pub(super) fn stage_picture_away(&self) -> bool {
        self.page_move
            .as_ref()
            .and_then(|page| page.film.as_ref())
            .is_some_and(|film| film.to_stage && film.holds_its_place())
    }

    /// The new page's opacity: 1, except when the old page could not be photographed.
    pub(super) fn page_opacity(&self) -> f32 {
        match &self.page_move {
            Some(page) if page.still.is_none() => {
                1.0 - page.still_left.value_at(motion::now()).clamp(0.0, 1.0)
            }
            _ => 1.0,
        }
    }

    /// The old page and what flies, over the new page. Call it once the new page is laid out,
    /// which says where the stage is. It takes no clicks, and asks for frames only while
    /// something moves.
    pub(super) fn page_move_layer(
        &mut self,
        theme: &KinoTheme,
        (viewport_w, viewport_h): (f32, f32),
        window: &mut Window,
    ) -> Option<AnyElement> {
        let in_editor = is_editor(page_key_of(&self.state));
        let stage = (in_editor && self.state.stage_shows_video()).then(|| self.stage_rect());
        let picture = stage.and_then(|_| self.stage_picture());
        let pictured = picture.is_some() && !self.state.stage_awaiting_visuals();
        self.stage_film = match (stage, &picture) {
            (Some(place), Some(picture)) if pictured => Some(StageFilm {
                project: self.state.project.id.clone(),
                place,
                picture: picture.clone(),
            }),
            _ => None,
        };

        let mut page = self.page_move.take()?;
        let reduce_motion = self.state.settings.reduce_motion;
        let now = motion::now();
        page.drawn = page.drawn.saturating_add(1);
        if page.drawn == 2 {
            page.since = Some(now);
        }
        let left = page.still_left.sample(window, reduce_motion);
        let mut moving = page.still_left.is_moving();
        if page.opens
            && page
                .since
                .is_none_or(|since| now.saturating_duration_since(since) < MotionSpec::PAGE_GROW)
        {
            moving = true;
        }

        let mut layer = div().absolute().inset_0();
        let whole = Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(viewport_w), px(viewport_h)),
        };
        if let Some(still) = page.still.clone().filter(|_| left > 0.0) {
            let parts = match &page.film {
                Some(film) => around(whole, film.hole),
                None => vec![whole],
            };
            // What the picture was lifted from is only light, which goes with the old page.
            layer = layer.children(page.film.as_ref().map(|film| {
                let hole = film.hole.intersect(&whole);
                crate::light_field::patch()
                    .left(hole.origin.x)
                    .top(hole.origin.y)
                    .w(hole.size.width)
                    .h(hole.size.height)
                    .opacity(left.min(1.0))
            }));
            layer = layer.child(
                div().absolute().inset_0().opacity(left.min(1.0)).child(
                    canvas(
                        |_, _, _| (),
                        move |_, (), window, _| {
                            for part in parts {
                                let square = gpui::Corners::default();
                                let _ = window.paint_image(
                                    part,
                                    whole,
                                    square,
                                    still.clone(),
                                    0,
                                    false,
                                );
                            }
                        },
                    )
                    .size_full(),
                ),
            );
        }

        if let Some(film) = &mut page.film {
            // A new video's first sync says whether it has a picture to show at all.
            let synced = self.live_bridge.is_none()
                || self
                    .active_document
                    .as_ref()
                    .is_some_and(|document| document.id == film.project);
            let target = if film.to_stage {
                stage
            } else {
                super::home::poster_place(&film.project)
            };
            match target {
                Some(target) => {
                    film.waited = 0;
                    film.place.set(target, now);
                }
                None => film.waited = film.waited.saturating_add(1),
            }
            let place = film.place.sample(window, reduce_motion);
            let old_look = film.old_look.sample(window, reduce_motion);
            let radius = film.radius.sample(window, reduce_motion).max(0.0);
            let here = film.here.sample(window, reduce_motion);
            film.shown = place;
            let still_flies = film.place.is_moving() || film.old_look.is_moving();
            if film.waited >= CARD_WAIT_FRAMES {
                film.here.set(0.0, now);
            } else if film.to_stage && !still_flies {
                if pictured {
                    // The stage shows the same picture at the same place from the next frame on.
                    film.over = true;
                } else if synced {
                    film.here.set(0.0, now);
                }
            } else if !film.to_stage
                && target.is_some_and(|target| apart(target, place) < 1.0)
                && old_look < 0.02
            {
                // The card shows its picture again under this one, with its words.
                film.here.set(0.0, now);
            }
            if film.here.target() == 0.0 && !film.here.is_moving() {
                film.over = true;
            }
            moving |= film.over || film.here.is_moving() || still_flies;

            let under = if film.to_stage && pictured {
                picture
            } else {
                cached_poster(&film.project)
            };
            // Without a picture of its own it keeps the old page's look to the end.
            let old_look = if under.is_some() { old_look } else { 1.0 };
            let mut flying = div().absolute().inset_0().opacity(here.clamp(0.0, 1.0));
            if let Some(under) = under {
                flying = flying
                    .child(motion::fly_picture(under, place, place, 1.0).radii(radius, radius));
            }
            if let Some(still) = page.still.clone().filter(|_| old_look > 0.0) {
                let hole = film.hole;
                let clean = film.clean.clone();
                flying = flying.child(
                    div().absolute().inset_0().opacity(old_look.min(1.0)).child(
                        canvas(
                            |_, _, _| (),
                            move |_, (), window, _| {
                                // The picture, or the window's scaled so its `hole` fills `place`.
                                let (w, h) =
                                    (f32::from(hole.size.width), f32::from(hole.size.height));
                                let lifted = motion::cover_bounds(place, w, h);
                                let corners = gpui::Corners::all(px(radius));
                                if let Some(clean) = clean {
                                    let _ =
                                        window.paint_image(place, lifted, corners, clean, 0, false);
                                    return;
                                }
                                let scale = f32::from(lifted.size.width) / w.max(1.0);
                                let image = Bounds {
                                    origin: gpui::point(
                                        lifted.origin.x - hole.origin.x * scale,
                                        lifted.origin.y - hole.origin.y * scale,
                                    ),
                                    size: gpui::size(
                                        px(viewport_w * scale),
                                        px(viewport_h * scale),
                                    ),
                                };
                                let _ = window.paint_image(place, image, corners, still, 0, false);
                            },
                        )
                        .size_full(),
                    ),
                );
            }
            layer = layer.child(flying);
        }

        if let Some(note) = &mut page.note {
            let bubble = motion::place_on_screen(motion::FIRST_BUBBLE_PLACE);
            if bubble.is_some() {
                note.way.set(1.0, now);
            } else {
                note.waited = note.waited.saturating_add(1);
            }
            let way = note.way.sample(window, reduce_motion).clamp(0.0, 1.0);
            let here = note.here.sample(window, reduce_motion).clamp(0.0, 1.0);
            // It fades into its bubble, or where it is when no panel shows one.
            if way > 0.99 || (bubble.is_none() && note.waited >= 2 * CARD_WAIT_FRAMES) {
                note.here.set(0.0, now);
            }
            // Its words start on the prompt's own words, and it is as wide as its bubble, so they
            // break into the same lines.
            let start = note.from.origin + gpui::point(px(8.0), px(8.0));
            let end = bubble.map_or(start, |bubble| bubble.origin);
            layer = layer.child(
                div()
                    .absolute()
                    .left(start.x + (end.x - start.x) * way)
                    .top(start.y + (end.y - start.y) * way)
                    .opacity(here)
                    .child(
                        crate::cinema::bubble(note.text.clone(), theme)
                            .when_some(bubble.map(|bubble| bubble.size.width), |note, w| {
                                note.w(w).max_w(w)
                            }),
                    ),
            );
            moving = true;
            if note.here.target() == 0.0 && !note.here.is_moving() {
                page.note = None;
            }
        }

        // A picture without a stage to land on yet stays where it is and asks for nothing.
        page.over = !moving && page.film.is_none() && page.note.is_none();
        if moving || page.over {
            window.request_animation_frame();
        }
        self.page_move = Some(page);
        Some(layer.into_any_element())
    }

    /// The stage's picture in window coordinates.
    fn stage_rect(&self) -> Bounds<Pixels> {
        let (left, top) = self.stage_origin;
        let (x, y) = self.stage_frame_place.get();
        let (frame_w, frame_h) = self.stage_frame_size.get();
        let project = &self.state.project;
        let (dx, dy, w, h) = picture_rect(frame_w, frame_h, project.width, project.height);
        Bounds {
            origin: gpui::point(px(left + x + dx), px(top + y + dy)),
            size: gpui::size(px(w), px(h)),
        }
    }

    /// While a video opens, how far panel number `order` (1 = the timeline,
    /// 2 = the side panel) still has to slide in from its edge: 1 = all the way, 0 = in place.
    /// Each starts `PANEL_STAGGER` after the one before and all land together.
    pub(super) fn panel_settle(&self, order: u32) -> f32 {
        let Some(page) = self.page_move.as_ref().filter(|page| page.opens) else {
            return 0.0;
        };
        let elapsed = page.since.map_or(std::time::Duration::ZERO, |since| {
            motion::now().saturating_duration_since(since)
        });
        motion::panel_settle_left(elapsed, MotionSpec::PANEL_STAGGER * order)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds {
            origin: gpui::point(px(x), px(y)),
            size: gpui::size(px(w), px(h)),
        }
    }

    #[test]
    fn a_picture_sent_back_in_the_air_goes_on_from_where_it_is() {
        let start = motion::now();
        let card = rect(80.0, 190.0, 410.0, 230.0);
        let stage = rect(0.0, 0.0, 1120.0, 630.0);
        let mut film = Film::new("a".into(), true, card, None);
        film.place.set(stage, start);
        // A move's clock starts on the second frame.
        film.place.step(start, false);
        film.place.step(start, false);
        let half = start + MotionSpec::TRAVEL / 3;
        film.shown = film.place.step(half, false).0;
        let shown = film.shown;
        assert!(apart(shown, card) > 20.0 && apart(shown, stage) > 20.0);
        let mut back = Film::new("a".into(), false, shown, Some(film));
        back.place.set(card, half);
        assert!(apart(back.place.step(half, false).0, shown) < 0.5);
        let landed = back.place.step(half + 3 * MotionSpec::TRAVEL, false);
        assert_eq!(landed, (card, false));
    }

    #[test]
    fn the_still_leaves_only_the_lifted_picture_out() {
        let whole = rect(0.0, 0.0, 1440.0, 940.0);
        let area = |r: &Bounds<Pixels>| f32::from(r.size.width) * f32::from(r.size.height);
        for hole in [
            rect(80.0, 190.0, 410.0, 230.0),
            rect(0.0, 0.0, 1120.0, 630.0),
        ] {
            let parts = around(whole, hole);
            let left = parts.iter().map(area).sum::<f32>();
            assert_eq!(left, area(&whole) - area(&hole));
        }
        assert_eq!(around(whole, rect(2000.0, 0.0, 10.0, 10.0)), vec![whole]);
    }
}
