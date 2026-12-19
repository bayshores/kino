//! Renders the calm, hardware-matte working monitor before the video has visual layers.
//! Only shows real backend data: opened pictures, real audio waveforms (when peaks exist),
//! real saved reference strips with their notes, and the agent's current plain headline.
//! No corner specs, no draft badges, no fake waveforms, no nested cards, and no duplicate plan
//! list (the plan already lives in the chat drawer right next to it).

use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    Bounds, Div, FontWeight, Hsla, ObjectFit, SharedString, div, img, point, prelude::*, px,
    relative, size,
};

use crate::desk::DeskItem;
use crate::state::AppState;
use crate::theme::{BundledFonts, KinoTheme, ThemeMode, hex, hexa};

/// Calm stagger between reference strips entering the monitor.
const REF_STAGGER_MS: u64 = 55;
/// Shortest monitor height that shows reference strips below or in place of the headline.
const REF_MIN_H: f32 = 240.0;

#[derive(Clone, Copy)]
struct MonitorPalette {
    surface: Hsla,
    track: Hsla,
    rule: Hsla,
    ink: Hsla,
    dim: Hsla,
    accent: Hsla,
    amber: Hsla,
}

impl MonitorPalette {
    fn of(theme: &KinoTheme) -> Self {
        if theme.mode == ThemeMode::Dark {
            Self {
                surface: hex(0x090b0f),
                track: hexa(0xffffff14),
                rule: hexa(0xffffff14),
                ink: hex(0xf0f2f5),
                dim: hex(0x949ca8),
                accent: hex(0xe8ecf2),
                amber: theme.needs_orange,
            }
        } else {
            Self {
                surface: hex(0xf0f1f4),
                track: hexa(0x11151d18),
                rule: hexa(0x11151d16),
                ink: hex(0x11151d),
                dim: hex(0x525b68),
                accent: hex(0x11151d),
                amber: theme.needs_orange,
            }
        }
    }
}

struct MonitorContent<'a> {
    headline: String,
    subtitle: String,
    is_access: bool,
    sound: Option<(String, Vec<f32>)>,
    picture: Option<(String, String)>,
    refs: Vec<(&'a str, &'a str, Option<&'a str>)>,
}

fn collect_monitor(state: &AppState, working: bool) -> MonitorContent<'_> {
    let mut headline = String::new();
    let mut subtitle = String::new();
    let mut is_access = false;
    let mut sound: Option<(String, Vec<f32>)> = None;
    let mut picture: Option<(String, String)> = None;

    for entry in state.desk.iter().rev() {
        match &entry.item {
            DeskItem::Sound { name, peaks, .. } if sound.is_none() && !peaks.is_empty() => {
                sound = Some((name.clone(), peaks.clone()));
            }
            DeskItem::Picture { name, path } if picture.is_none() => {
                picture = Some((name.clone(), path.clone()));
            }
            DeskItem::Access {
                places,
                said,
                running,
            } if headline.is_empty() && *running => {
                is_access = true;
                headline = format!("Looking in {}", crate::drawer::join_places(places));
                subtitle = said.clone();
            }
            DeskItem::Words { said, target } if headline.is_empty() => {
                headline = said.clone();
                if !target.trim().is_empty()
                    && !target.trim().eq_ignore_ascii_case(said.trim())
                    && !looks_noisy_command(target)
                {
                    subtitle = target.clone();
                }
            }
            DeskItem::FileText { name, lines } if headline.is_empty() => {
                headline = format!("Reading {name}");
                subtitle = lines
                    .iter()
                    .find(|l| !l.trim().is_empty())
                    .cloned()
                    .unwrap_or_default();
            }
            _ => {}
        }
    }

    if headline.is_empty()
        && let Some(plan) = state.plan_progress.as_ref().filter(|p| p.total > 0)
    {
        if plan.awaiting_approval {
            headline = "Review the plan to start building".to_string();
        } else if !plan.current.is_empty() {
            headline = plan.current.clone();
        }
    }

    if headline.is_empty() {
        if let Some(brief) = state.desk.iter().find_map(|e| match &e.item {
            DeskItem::Brief { text } => Some(text.as_str()),
            _ => None,
        }) {
            headline = brief.to_string();
        } else if !state.brief_summary.trim().is_empty() {
            headline = state.brief_summary.trim().to_string();
        } else if state.held {
            headline = "Agent paused".to_string();
        } else if working {
            headline = "Preparing your video".to_string();
        } else {
            headline = "Send a note to start".to_string();
        }
    }

    let refs: Vec<(&str, &str, Option<&str>)> = state
        .studying
        .saved
        .iter()
        .take(3)
        .filter(|r| r.strip_path.is_some() || !r.take.trim().is_empty())
        .map(|r| (r.title.as_str(), r.take.as_str(), r.strip_path.as_deref()))
        .collect();

    MonitorContent {
        headline,
        subtitle,
        is_access,
        sound,
        picture,
        refs,
    }
}

/// Filters noisy inline shell commands out of the monitor subtitle.
fn looks_noisy_command(s: &str) -> bool {
    let t = s.trim();
    t.starts_with("/usr/")
        || t.starts_with("/opt/")
        || t.starts_with("mkdir ")
        || t.starts_with("python")
        || t.starts_with("ffmpeg")
        || t.contains(" && ")
        || t.contains(" | ")
}

/// Renders the calm monitor surface while the video has no rendered visual layer yet.
/// Returns `None` once the video has a real visual frame to show.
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
    let pal = MonitorPalette::of(theme);
    let working = state.voice.working || state.crew.iter().any(|c| c.working);
    let live_anim = working && !state.held && !state.settings.reduce_motion;
    let draft_wait = state
        .plan_progress
        .as_ref()
        .is_some_and(|p| p.awaiting_approval);
    let content = collect_monitor(state, working);
    let pad = (frame_w * 0.04).clamp(24.0, 48.0);
    let bar_color = if state.held || draft_wait || content.is_access {
        pal.amber
    } else {
        pal.accent
    };

    // When the agent has real reference strips or an opened picture, give them the frame cleanly.
    if frame_h >= REF_MIN_H && !content.refs.is_empty() {
        return Some(render_refs_monitor(
            &content, pal, fonts, pad, live_anim, bar_color,
        ));
    }

    if let Some((name, path)) = &content.picture {
        return Some(render_picture_monitor(
            name, path, &content, pal, fonts, pad, live_anim, bar_color,
        ));
    }

    let title_size = match content.headline.chars().count() {
        0..=44 => 24.0,
        45..=90 => 20.0,
        _ => 17.0,
    };

    let mut center = div()
        .w_full()
        .max_w(px(560.0))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(12.0))
        .child(
            div()
                .w_full()
                .text_center()
                .font_family(fonts.display.clone())
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(title_size))
                .line_height(relative(1.25))
                .text_color(pal.ink)
                .line_clamp(3)
                .child(crate::motion::key_fade(
                    "monitor-headline",
                    content.headline.clone(),
                    move |prev, next, t| {
                        let mut box_el = div().w_full().relative();
                        if let Some(old) = prev.filter(|_| t < 0.999) {
                            box_el = box_el.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .opacity(1.0 - t)
                                    .line_clamp(3)
                                    .child(old),
                            );
                        }
                        box_el.child(div().opacity(t).line_clamp(3).child(next))
                    },
                )),
        );

    if !content.subtitle.is_empty() {
        center = center.child(
            div()
                .w_full()
                .text_center()
                .font_family(fonts.ui_sans.clone())
                .text_size(px(13.5))
                .line_height(relative(1.4))
                .text_color(pal.dim)
                .line_clamp(2)
                .child(content.subtitle),
        );
    }

    if content.is_access {
        center = center.child(
            div()
                .text_center()
                .font_family(fonts.ui_sans.clone())
                .text_size(px(13.0))
                .text_color(pal.amber)
                .child("macOS may ask you to allow kino."),
        );
    }

    if let Some((track_name, peaks)) = content.sound {
        center = center.child(
            div()
                .w_full()
                .pt(px(8.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.0))
                .child(real_waveform("monitor-sound-wave", peaks, 44.0, pal.ink))
                .child(
                    div()
                        .font_family(fonts.mono.clone())
                        .text_size(px(12.0))
                        .text_color(pal.dim)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(track_name),
                ),
        );
    } else if live_anim || draft_wait || state.held {
        center = center.child(div().pt(px(6.0)).child(quiet_progress_hairline(
            "monitor-activity-line",
            180.0,
            pal.track,
            bar_color,
            live_anim,
        )));
    }

    Some(
        div()
            .size_full()
            .bg(pal.surface)
            .p(px(pad))
            .flex()
            .items_center()
            .justify_center()
            .child(center),
    )
}

/// Real saved reference frame strips laid out flat on the monitor surface (zero card chrome).
fn render_refs_monitor(
    content: &MonitorContent<'_>,
    pal: MonitorPalette,
    fonts: &BundledFonts,
    pad: f32,
    live_anim: bool,
    bar_color: Hsla,
) -> Div {
    let mut header = div()
        .w_full()
        .pb(px(12.0))
        .border_b_1()
        .border_color(pal.rule)
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .font_family(fonts.display.clone())
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(18.0))
                .line_height(relative(1.25))
                .text_color(pal.ink)
                .line_clamp(1)
                .child(content.headline.clone()),
        );

    if live_anim {
        header = header.child(quiet_progress_hairline(
            "monitor-refs-line",
            120.0,
            pal.track,
            bar_color,
            true,
        ));
    }

    let mut list = div()
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_hidden()
        .flex()
        .flex_col()
        .gap(px(18.0));

    for (ix, (title, take, strip_path)) in content.refs.iter().enumerate() {
        let mut item = div().w_full().flex().flex_col().gap(px(6.0)).child(
            div()
                .font_family(fonts.mono.clone())
                .text_size(px(12.0))
                .text_color(pal.ink)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child((*title).to_string()),
        );

        if let Some(path) = strip_path {
            item = item.child(
                div().w_full().h(px(76.0)).overflow_hidden().child(
                    img(PathBuf::from(*path))
                        .size_full()
                        .object_fit(ObjectFit::Cover),
                ),
            );
        }

        if !take.trim().is_empty() {
            item = item.child(
                div()
                    .font_family(fonts.ui_sans.clone())
                    .text_size(px(12.5))
                    .line_height(relative(1.35))
                    .text_color(pal.dim)
                    .line_clamp(2)
                    .child((*take).to_string()),
            );
        }

        list = list.child(
            crate::motion::entrance(SharedString::from(format!("mon-ref-{ix}-{title}")), item)
                .rise(4.0)
                .delay(Duration::from_millis(REF_STAGGER_MS * ix as u64)),
        );
    }

    div()
        .size_full()
        .bg(pal.surface)
        .p(px(pad))
        .flex()
        .flex_col()
        .gap(px(18.0))
        .child(header)
        .child(list)
}

/// Real opened image preview placed cleanly on the monitor surface without borders.
#[allow(clippy::too_many_arguments)]
fn render_picture_monitor(
    name: &str,
    path: &str,
    content: &MonitorContent<'_>,
    pal: MonitorPalette,
    fonts: &BundledFonts,
    pad: f32,
    live_anim: bool,
    bar_color: Hsla,
) -> Div {
    let mut footer = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_family(fonts.mono.clone())
                .text_size(px(12.0))
                .text_color(pal.dim)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(if !content.headline.is_empty() {
                    content.headline.clone()
                } else {
                    name.to_string()
                }),
        );

    if live_anim {
        footer = footer.child(quiet_progress_hairline(
            "monitor-pic-line",
            88.0,
            pal.track,
            bar_color,
            true,
        ));
    }

    div()
        .size_full()
        .bg(pal.surface)
        .p(px(pad))
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(
            div().flex_1().min_h_0().w_full().overflow_hidden().child(
                img(PathBuf::from(path))
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            ),
        )
        .child(footer)
}

/// Real measured audio waveform rendered with solid quads only (never called with empty peaks).
fn real_waveform(id: &'static str, peaks: Vec<f32>, height: f32, color: Hsla) -> Div {
    let bars = crate::desk::wave_bars(&peaks, 56);
    div()
        .w_full()
        .h(px(height))
        .child(crate::motion::loop_canvas(
            id,
            false,
            move |bounds, _age, _still, window| {
                if bars.is_empty() {
                    return;
                }
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                let step = w / bars.len() as f32;
                let bar_w = (step * 0.55).max(1.5);
                let mid = h * 0.5;
                for (i, amp) in bars.iter().enumerate() {
                    let bar_h = (amp.clamp(0.08, 1.0) * h).max(2.0);
                    window.paint_quad(gpui::fill(
                        Bounds::new(
                            point(
                                bounds.origin.x + px(i as f32 * step),
                                bounds.origin.y + px(mid - bar_h * 0.5),
                            ),
                            size(px(bar_w), px(bar_h)),
                        ),
                        color.opacity(0.28 + 0.58 * amp.clamp(0.0, 1.0)),
                    ));
                }
            },
        ))
}

/// Minimal 2px hairline indicator that glides calmly while working and rests still when paused.
fn quiet_progress_hairline(
    id: &'static str,
    width: f32,
    track: Hsla,
    fill_color: Hsla,
    active: bool,
) -> Div {
    div()
        .w(px(width))
        .h(px(2.0))
        .overflow_hidden()
        .child(crate::motion::loop_canvas(
            id,
            active,
            move |bounds, age, still, window| {
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                window.paint_quad(gpui::fill(bounds, track));
                if still || !active {
                    window.paint_quad(gpui::fill(
                        Bounds::new(bounds.origin, size(px(w * 0.34), px(h))),
                        fill_color.opacity(0.55),
                    ));
                    return;
                }
                let seg_w = w * 0.28;
                let travel = w + seg_w;
                let pos = ((age.unwrap_or(0.0) / 2.2).fract() * travel) - seg_w;
                let x0 = pos.max(0.0);
                let x1 = (pos + seg_w).min(w);
                if x1 > x0 {
                    window.paint_quad(gpui::fill(
                        Bounds::new(
                            point(bounds.origin.x + px(x0), bounds.origin.y),
                            size(px(x1 - x0), px(h)),
                        ),
                        fill_color.opacity(0.85),
                    ));
                }
            },
        ))
}

/// Renders a calm breathing solid-fill overlay using `loop_canvas` (zero gradients, zero idle
/// frames when inactive or under Reduce Motion).
pub(crate) fn breathing_fill(
    id: SharedString,
    active: bool,
    color: Hsla,
    min_alpha: f32,
    span_alpha: f32,
    freq_hz: f32,
) -> Div {
    div().size_full().child(crate::motion::loop_canvas(
        id,
        active,
        move |bounds, age, still, window| {
            let wave = if still || !active {
                0.5
            } else {
                0.5 + 0.5 * (age.unwrap_or(0.0) * std::f32::consts::TAU * freq_hz).sin()
            };
            window.paint_quad(gpui::fill(
                bounds,
                color.opacity((min_alpha + span_alpha * wave).clamp(0.0, 1.0)),
            ));
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_noisy_command_filters_shell_invocations() {
        assert!(looks_noisy_command("/usr/bin/python3 -c 'print(1)'"));
        assert!(looks_noisy_command("mkdir -p /tmp/clipcheck && ls"));
        assert!(!looks_noisy_command("godspeed_intro.mp4"));
    }
}
