//! Record your screen: the page where a screen or window is picked, the small bar that stays
//! while a recording runs, and the clock in the panel head that opens the bar.

use std::sync::Arc;

use gpui::{
    AnyElement, App, Div, ElementId, FontWeight, Hsla, IntoElement, ObjectFit, RenderImage, Role,
    SharedString, Window, deferred, div, img, linear_color_stop, linear_gradient, prelude::*, px,
};

use crate::cinema::{self, ButtonSize, SlabTone, ink, slab};
use crate::motion::{MotionSpec, presence_keep};
use crate::overlays::{sheet_fill, sheet_shadow};
use crate::settings_tiles::inks;
use crate::state::{AppState, RecorderTargetMode, RecorderTargetOption};
use crate::theme::ThemeMode;
use crate::theme::{BundledFonts, Geometry, KinoTheme, hex};

/// Interactive events of the page, the bar and the clock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecorderEvent {
    TogglePopover,
    ClosePopover,
    RecheckPermissions,
    OpenScreenSettings,
    SetTargetMode(RecorderTargetMode),
    SelectTarget(u64),
    ToggleSystemAudio,
    ToggleMic,
    StartRecording,
    SendMark,
    PauseResume { pause: bool },
    StopRecording,
    UseLastInChat,
    DismissLastSaved,
}

/// The light of a recording: Start, Stop and the bar while it runs.
fn record_light() -> Hsla {
    hex(0xe8505b)
}

/// How long a recording has run: "0:42", "12:05".
pub fn format_clock(secs: u64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// Shortens a target's name so the bar keeps its width.
pub fn short_target_label(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars || max_chars <= 3 {
        return trimmed.to_string();
    }
    let head: String = trimmed.chars().take(max_chars - 3).collect();
    format!("{head}...")
}

/// Seconds the recording has run.
fn elapsed(state: &AppState) -> u64 {
    if state.recorder_snapshot.active {
        state.recorder_snapshot.elapsed_secs
    } else {
        state.recording_elapsed_secs
    }
}

/// The running clock in the panel head; a click shows or hides the recording bar.
pub fn render_topbar_record_pod<F>(
    state: &AppState,
    theme: &KinoTheme,
    on_event: F,
) -> impl IntoElement + use<F>
where
    F: Fn(RecorderEvent, &mut Window, &mut App) + Clone + 'static,
{
    crate::ui_rules::claim_control(
        crate::ui_rules::ControlRole::ScreenRecorder,
        "topbar-record",
    );
    let paused = state.recorder_snapshot.paused;
    let clock = format_clock(elapsed(state));
    let spoken = if paused {
        format!("Recording paused at {clock}")
    } else {
        format!("Recording, {clock}")
    };
    cinema::button("topbar-record", clock, theme)
        .width(84.0)
        .glow(record_light())
        .lit(if paused { 0.25 } else { 0.8 })
        .spoken(spoken)
        .on_click(move |_, window, cx| on_event(RecorderEvent::TogglePopover, window, cx))
}

/// What the page shows; kept while the page leaves.
#[derive(Clone)]
struct Page {
    permission: Option<bool>,
    loading: bool,
    error: Option<String>,
    /// Screens first, then windows.
    targets: Vec<RecorderTargetOption>,
    picked: Option<(bool, u64)>,
    mac_sound: bool,
    mic: bool,
    saved: Option<String>,
}

/// What the bar shows; kept while the bar leaves.
#[derive(Clone)]
struct Bar {
    secs: u64,
    paused: bool,
    target: String,
    marks: u64,
    error: Option<String>,
}

/// The recorder over the window: the page before a recording, the bar while one runs.
pub fn render_recorder_popover<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    window_h: f32,
    on_home: bool,
    on_event: F,
) -> AnyElement
where
    F: Fn(RecorderEvent, &mut Window, &mut App) + Clone + 'static,
{
    let snap = &state.recorder_snapshot;
    let open = state.recorder_popover_open;
    let running = snap.active || state.recording;
    let error = state
        .recorder_error
        .clone()
        .filter(|error| !error.trim().is_empty());
    let page = (open && !running).then(|| Page {
        permission: state.recorder_permission_screen,
        loading: state.recorder_loading,
        error: error.clone(),
        targets: state
            .recorder_displays
            .iter()
            .chain(&state.recorder_windows)
            .cloned()
            .collect(),
        picked: state.recorder_selected_target_id.map(|id| {
            (
                state.recorder_target_mode == RecorderTargetMode::Display,
                id,
            )
        }),
        mac_sound: state.recorder_system_audio,
        mic: state.recorder_mic,
        saved: snap
            .last_saved_name
            .clone()
            .filter(|name| !name.trim().is_empty()),
    });
    let bar = (open && running).then(|| Bar {
        secs: elapsed(state),
        paused: snap.paused,
        target: short_target_label(&snap.target_label, 22),
        marks: snap.marks as u64,
        error,
    });

    let (page_theme, page_fonts, on_page) = (*theme, fonts.clone(), on_event.clone());
    // The bar is dark in both themes, so its red light reads the same over anything.
    let bar_theme = KinoTheme::for_mode(ThemeMode::Dark, false);
    // Home's rain stays behind the page; its words are light on it, so only on the dark theme.
    let rain = page
        .as_ref()
        .filter(|_| on_home && theme.mode.is_dark())
        .and_then(|_| crate::new_video::home_picture(state));
    div()
        .absolute()
        .inset_0()
        .child(
            presence_keep("recorder-page", page, move |page, t| {
                let rain = rain.clone();
                render_page(
                    page,
                    rain,
                    t,
                    &page_theme,
                    &page_fonts,
                    (window_w, window_h),
                    &on_page,
                )
            })
            .durations(MotionSpec::OVERLAY_ENTER, MotionSpec::OVERLAY_LEAVE),
        )
        .child(
            presence_keep("recorder-bar", bar, move |bar, t| {
                render_bar(bar, t, &bar_theme, (window_w, window_h), on_home, &on_event)
            })
            .durations(MotionSpec::OVERLAY_ENTER, MotionSpec::OVERLAY_LEAVE),
        )
        .map(|both| deferred(both).with_priority(3).into_any_element())
}

/// A button of the recorder that sends `event`.
fn action<F>(
    id: &'static str,
    label: &'static str,
    event: RecorderEvent,
    theme: &KinoTheme,
    on_event: &F,
) -> cinema::Button
where
    F: Fn(RecorderEvent, &mut Window, &mut App) + Clone + 'static,
{
    let on_click = on_event.clone();
    cinema::button(id, label, theme)
        .size(ButtonSize::Large)
        .on_click(move |_, window, cx| on_click(event.clone(), window, cx))
}

fn words(size: f32, text: impl Into<SharedString>) -> Div {
    div().text_size(px(size)).child(text.into())
}

/// The page itself has no fill: the shell fades the page behind it out, so the window's own light
/// stays (see `recorder_behind`).
fn render_page<F>(
    page: Page,
    rain: Option<Arc<RenderImage>>,
    t: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    (window_w, window_h): (f32, f32),
    on_event: &F,
) -> impl IntoElement + use<F>
where
    F: Fn(RecorderEvent, &mut Window, &mut App) + Clone + 'static,
{
    // The page behind leaves in the first part of the move (see the shell), then this one arrives.
    let t = ((t - 0.5) / 0.5).clamp(0.0, 1.0);
    let pad = if window_w < 720.0 { 20.0 } else { 40.0 };
    let page_w = (window_w - 2.0 * pad).min(1200.0);
    let column = || div().w_full().flex().flex_col();

    let head = div()
        .w_full()
        .flex()
        .items_start()
        .justify_between()
        .gap(px(20.0))
        .child(
            column()
                .child(
                    words(44.0, "Record your screen")
                        .line_height(px(52.0))
                        .font_family(fonts.display.clone())
                        .font_weight(FontWeight::BOLD),
                )
                .child(words(
                    20.0,
                    "Pick what to record. It goes straight into your prompt.",
                )),
        )
        .child(action(
            "rec-close",
            "Back",
            RecorderEvent::ClosePopover,
            theme,
            on_event,
        ));

    let mut body = column().gap(px(24.0)).child(head);
    if let Some(error) = &page.error {
        body = body.child(notice(theme).child(words(17.0, error.clone())));
    }
    if page.permission == Some(false) {
        body = body.child(
            notice(theme)
                .child(
                    words(
                        17.0,
                        "macOS lets kino record only after you allow Screen Recording in System \
                         Settings.",
                    )
                    .flex_1()
                    .min_w(px(260.0)),
                )
                .child(action(
                    "rec-recheck",
                    "Check again",
                    RecorderEvent::RecheckPermissions,
                    theme,
                    on_event,
                ))
                .child(
                    action(
                        "rec-open-settings",
                        "Open System Settings",
                        RecorderEvent::OpenScreenSettings,
                        theme,
                        on_event,
                    )
                    .lit(0.75),
                ),
        );
    } else {
        body = body.child(if page.targets.is_empty() {
            let line = if page.loading {
                "Looking for screens and windows"
            } else {
                "No screen or open window was found."
            };
            notice(theme).child(words(17.0, line)).into_any_element()
        } else {
            target_cards(&page, page_w, theme, on_event).into_any_element()
        });
        body = body.child(sound_bar(&page, theme, on_event));
    }
    if let Some(saved) = &page.saved {
        body = body.child(
            notice(theme)
                .child(
                    words(
                        17.0,
                        format!("\"{}\" is saved in your media.", saved.trim()),
                    )
                    .flex_1()
                    .min_w(px(200.0)),
                )
                .child(action(
                    "rec-dismiss-saved",
                    "Dismiss",
                    RecorderEvent::DismissLastSaved,
                    theme,
                    on_event,
                ))
                .child(action(
                    "rec-use-in-chat",
                    "Use it in chat",
                    RecorderEvent::UseLastInChat,
                    theme,
                    on_event,
                )),
        );
    }

    div()
        .id("rec-popover")
        .occlude()
        .absolute()
        .inset_0()
        .opacity(t)
        .text_color(ink(theme))
        .font_family(fonts.ui_sans.clone())
        .children(rain.map(|rain| {
            div()
                .absolute()
                .inset_0()
                .overflow_hidden()
                .child(img(rain).size_full().object_fit(ObjectFit::Cover))
        }))
        .child(
            div()
                .id("rec-target-scroll")
                .absolute()
                .inset_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .items_center()
                .pt(px(Geometry::TOPBAR_H + 24.0))
                .pb(px(40.0))
                .child(
                    div()
                        .relative()
                        .top(px((1.0 - t) * (window_h * 0.03).min(24.0)))
                        .w(px(page_w))
                        .child(body),
                ),
        )
}

/// A line of words with the buttons that go with it.
fn notice(theme: &KinoTheme) -> Div {
    slab(SlabTone::Shade, theme)
        .w_full()
        .min_h(px(74.0))
        .px(px(24.0))
        .py(px(14.0))
        .rounded(px(20.0))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(12.0))
}

/// One card per screen and window. The drawing shows which part of the screen gets recorded.
fn target_cards<F>(page: &Page, page_w: f32, theme: &KinoTheme, on_event: &F) -> Div
where
    F: Fn(RecorderEvent, &mut Window, &mut App) + Clone + 'static,
{
    const GAP: f32 = 12.0;
    const RADIUS: f32 = 20.0;
    let many = page.targets.len() > 3;
    let columns = match page_w {
        w if w >= 960.0 && many => 4.0,
        w if w >= 720.0 => 3.0,
        w if w >= 480.0 => 2.0,
        _ => 1.0,
    };
    let card_w = ((page_w - GAP * (columns - 1.0)) / columns).floor();
    let card_h = if many { 220.0 } else { 290.0 };
    let dark = theme.mode.is_dark();
    let color = ink(theme);
    let shapes = inks(theme);
    let glow = cinema::rest_glow(theme);

    let cards = page.targets.iter().map(|target| {
        let picked = page.picked == Some((target.is_display, target.id));
        let (is_display, id) = (target.is_display, target.id);
        let on_pick = on_event.clone();
        let kind = if is_display { "disp" } else { "win" };
        let key = format!("rec-target-{kind}-{id}");
        let el = slab(SlabTone::Shade, theme)
            .id(ElementId::Name(key.clone().into()))
            .size_full()
            .role(Role::RadioButton)
            .aria_label(target.title.clone())
            .aria_selected(picked)
            .on_click(move |_, window, cx| {
                let mode = if is_display {
                    RecorderTargetMode::Display
                } else {
                    RecorderTargetMode::Window
                };
                on_pick(RecorderEvent::SetTargetMode(mode), window, cx);
                on_pick(RecorderEvent::SelectTarget(id), window, cx);
            });
        let ring = crate::motion::tween_on(
            ElementId::Name(format!("{key}-ring").into()),
            picked,
            move |t| {
                let light = if dark { 0.2 } else { 0.28 };
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(RADIUS))
                    .bg(glow.opacity(light * t))
                    .border(px(3.0))
                    .border_color(color.opacity(t))
            },
        );
        // As large as a card that is narrow lets it be.
        let screen_h: f32 = f32::min(card_h - 130.0, (card_w - 40.0) / 1.6);
        let screen = div()
            .w(px(screen_h * 1.6))
            .h(px(screen_h))
            .rounded(px(10.0))
            .bg(if is_display {
                shapes.pale
            } else {
                shapes.clear
            })
            .flex()
            .items_center()
            .justify_center()
            .when(!is_display, |el| {
                el.child(
                    div()
                        .w(px(screen_h * 0.92))
                        .h(px(screen_h * 0.62))
                        .rounded(px(7.0))
                        .bg(shapes.pale),
                )
            });
        let mut name = div().h(px(74.0)).flex().flex_col().px(px(20.0)).child(
            words(20.0, target.title.clone())
                .font_weight(FontWeight::SEMIBOLD)
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap(),
        );
        if !target.subtitle.is_empty() && target.subtitle != target.title {
            name = name.child(
                words(15.0, target.subtitle.clone())
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap(),
            );
        }
        let inner = div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .child(ring)
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(screen),
            )
            .child(name);
        div().w(px(card_w)).h(px(card_h)).child(cinema::lit_box(
            ElementId::Name(format!("{key}-light").into()),
            el,
            RADIUS,
            glow,
            0.0,
            theme,
            inner,
        ))
    });
    div()
        .w_full()
        .flex()
        .flex_wrap()
        .gap(px(GAP))
        .children(cards)
}

/// Which sound goes in, and the button that starts.
fn sound_bar<F>(page: &Page, theme: &KinoTheme, on_event: &F) -> Div
where
    F: Fn(RecorderEvent, &mut Window, &mut App) + Clone + 'static,
{
    let toggle = |id, label: &'static str, on: bool, event| {
        let button = action(id, label, event, theme, on_event)
            .spoken(format!("{label}, {}", if on { "on" } else { "off" }));
        // Off sits in the dark, on is lit.
        slab(SlabTone::Shade, theme).rounded(px(12.0)).child(if on {
            button.lit(0.85)
        } else {
            button.quiet()
        })
    };
    notice(theme)
        .child(
            words(20.0, "Record sound from")
                .font_weight(FontWeight::SEMIBOLD)
                .mr(px(12.0)),
        )
        .child(toggle(
            "rec-toggle-sys-audio",
            "The Mac",
            page.mac_sound,
            RecorderEvent::ToggleSystemAudio,
        ))
        .child(toggle(
            "rec-toggle-mic",
            "Your microphone",
            page.mic,
            RecorderEvent::ToggleMic,
        ))
        .child(div().flex_1())
        .child(
            action(
                "rec-start",
                "Start recording",
                RecorderEvent::StartRecording,
                theme,
                on_event,
            )
            .size(ButtonSize::Answer)
            .glow(record_light())
            .lit(0.9),
        )
}

fn render_bar<F>(
    bar: Bar,
    t: f32,
    theme: &KinoTheme,
    (window_w, window_h): (f32, f32),
    on_home: bool,
    on_event: &F,
) -> impl IntoElement + use<F>
where
    F: Fn(RecorderEvent, &mut Window, &mut App) + Clone + 'static,
{
    // On Home it stands in the window's head, between its lights and Settings, clear of the prompt
    // and the project pictures.
    let bar_w = (window_w - if on_home { 220.0 } else { 32.0 }).min(720.0);
    let (high, pad) = if on_home { (72.0, 8.0) } else { (84.0, 14.0) };
    let marks = match bar.marks {
        0 => String::new(),
        1 => ", 1 mark".to_string(),
        n => format!(", {n} marks"),
    };
    let doing = match (bar.paused, bar.target.is_empty()) {
        (true, _) => "Paused".to_string(),
        (_, true) => "Recording".to_string(),
        _ => bar.target.clone(),
    };
    let line = bar.error.clone().unwrap_or(format!("{doing}{marks}"));
    let red = record_light();
    let glow = crate::motion::tween_on("rec-bar-light", !bar.paused, move |on| {
        let light = red.opacity(0.5 * on);
        div()
            .absolute()
            .inset_0()
            .rounded(px(24.0))
            .bg(linear_gradient(
                30.0,
                linear_color_stop(light, 0.0),
                linear_color_stop(light.opacity(0.0), 0.6),
            ))
    });

    let sheet = div()
        .id("rec-bar")
        .occlude()
        .relative()
        .top(px((1.0 - t) * 24.0))
        .opacity(t)
        .w(px(bar_w))
        .min_h(px(high))
        .px(px(24.0))
        .py(px(pad))
        .rounded(px(24.0))
        .bg(Hsla {
            a: 1.0,
            ..sheet_fill(theme)
        })
        .shadow(sheet_shadow(theme, t))
        .text_color(ink(theme))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(10.0))
        .child(glow)
        .child(
            div()
                .relative()
                .flex_1()
                .min_w(px(130.0))
                .flex()
                .flex_col()
                .child(
                    words(32.0, format_clock(bar.secs))
                        .line_height(px(36.0))
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(
                    words(14.0, line)
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap(),
                ),
        )
        .child(action(
            "rec-mark-send",
            "Mark this",
            RecorderEvent::SendMark,
            theme,
            on_event,
        ))
        .child(
            action(
                "rec-pause-resume",
                if bar.paused { "Go on" } else { "Pause" },
                RecorderEvent::PauseResume { pause: !bar.paused },
                theme,
                on_event,
            )
            .width(84.0),
        )
        .child(
            action(
                "rec-stop-save",
                "Stop and use it",
                RecorderEvent::StopRecording,
                theme,
                on_event,
            )
            .glow(record_light())
            .lit(0.9),
        );

    // Only the bar takes clicks; the window under it stays in use.
    div()
        .absolute()
        .left_0()
        .right_0()
        .map(|place| {
            if on_home {
                place.top(px(6.0))
            } else {
                place.bottom(px((window_h * 0.15).min(140.0)))
            }
        })
        .flex()
        .justify_center()
        .child(sheet)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_and_short_target_format_cleanly() {
        assert_eq!(format_clock(0), "0:00");
        assert_eq!(format_clock(14), "0:14");
        assert_eq!(format_clock(125), "2:05");
        assert_eq!(short_target_label("", 16), "");
        assert_eq!(short_target_label("Display 1", 16), "Display 1");
        assert_eq!(
            short_target_label("Very Long Browser Window Title", 16),
            "Very Long Bro..."
        );
    }

    #[test]
    fn target_mode_enum_defaults_to_window() {
        assert_eq!(RecorderTargetMode::default(), RecorderTargetMode::Window);
    }
}
