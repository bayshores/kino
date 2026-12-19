//! Draws the live Director's Slate stage while a video has no visual layers rendered yet.
//! Instead of an empty dark rectangle with fading text lines, it surfaces the real material
//! already in the project: the active action inside an optical luminous-bezel frame, the full
//! plan roadmap rail, real reference frame contact sheets, imported sound/picture previews, and
//! a living beat/duration ruler. Every looping animation stops when idle, paused, or under
//! Reduce Motion, so a still slate costs zero frames.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    Bounds, Div, FontWeight, Hsla, ObjectFit, SharedString, div, img, point, prelude::*, px,
    relative, size,
};

use crate::desk::DeskItem;
use crate::state::{AppState, PlanProgress};
use crate::theme::{BundledFonts, KinoTheme, ThemeMode, hex, hexa};

/// Calm stagger between reference contact-sheet frames entering the slate.
const REF_STAGGER_MS: u64 = 55;
/// Narrowest stage frame that splits into Hero + Plan Rail columns.
const SPLIT_MIN_W: f32 = 620.0;
/// Shortest stage frame height that shows the reference contact sheet row.
const REF_STRIP_MIN_H: f32 = 340.0;

/// Inks and surfaces tuned for both Dark (obsidian hardware) and Light (gallery paper) modes.
#[derive(Clone, Copy)]
struct SlatePalette {
    dark: bool,
    stage: Hsla,
    card: Hsla,
    card_soft: Hsla,
    border: Hsla,
    border_strong: Hsla,
    ink: Hsla,
    dim: Hsla,
    faint: Hsla,
    ok: Hsla,
    amber: Hsla,
}

impl SlatePalette {
    fn of(theme: &KinoTheme) -> Self {
        if theme.mode == ThemeMode::Dark {
            Self {
                dark: true,
                stage: hex(0x07090e),
                card: hex(0x0e121a),
                card_soft: hexa(0xffffff09),
                border: hexa(0xffffff17),
                border_strong: hexa(0xffffff28),
                ink: hex(0xf3f5f9),
                dim: hex(0x98a5b8),
                faint: hex(0x525e70),
                ok: theme.ok,
                amber: theme.needs_orange,
            }
        } else {
            Self {
                dark: false,
                stage: hex(0xeef1f6),
                card: hex(0xf8f9fc),
                card_soft: hexa(0x12161f08),
                border: hexa(0x12161f18),
                border_strong: hexa(0x12161f2b),
                ink: hex(0x12161f),
                dim: hex(0x4f5a6b),
                faint: hex(0x8a95a6),
                ok: theme.ok,
                amber: theme.needs_orange,
            }
        }
    }
}

/// Extracted snapshot of the real content shown on the Director's Slate.
struct SlateContent<'a> {
    headline: String,
    subtitle: String,
    status_word: String,
    is_access: bool,
    access_places: Vec<String>,
    sound: Option<(String, Vec<f32>)>,
    picture: Option<(String, String)>,
    refs: Vec<(&'a str, &'a str, Option<&'a str>)>,
    plan: Option<&'a PlanProgress>,
    duration_secs: f64,
    spec_line: String,
}

fn format_duration(secs: f64) -> String {
    let clamped = secs.max(0.0);
    let mins = (clamped / 60.0).floor() as u32;
    let rem = clamped - (mins as f64 * 60.0);
    if rem.fract().abs() < 0.05 {
        format!("{mins}:{:02}", rem.round() as u32)
    } else {
        format!("{mins}:{rem:04.1}")
    }
}

/// Picks the best current headline, subtitle, sound, picture, and reference strips from `AppState`.
fn collect_slate(state: &AppState, working: bool) -> SlateContent<'_> {
    let mut headline = String::new();
    let mut subtitle = String::new();
    let mut is_access = false;
    let mut access_places = Vec::new();
    let mut sound: Option<(String, Vec<f32>)> = None;
    let mut picture: Option<(String, String)> = None;

    for entry in state.desk.iter().rev() {
        match &entry.item {
            DeskItem::Sound { name, peaks, .. } if sound.is_none() => {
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
                access_places = places.clone();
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
            headline = "Review your draft plan before building".to_string();
            subtitle = "Approve the steps in the panel to start assembling scenes.".to_string();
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
            subtitle = "Resume when you are ready to continue.".to_string();
        } else if working {
            headline = "Preparing your video".to_string();
            subtitle = "Gathering references, sound, and scene structure.".to_string();
        } else {
            headline = "Ready for your first scene".to_string();
            subtitle = "Send a note to draft a plan and start building.".to_string();
        }
    }

    let plan = state.plan_progress.as_ref().filter(|p| p.total > 0);
    let status_word = if state.held {
        "Paused".to_string()
    } else if plan.is_some_and(|p| p.awaiting_approval) {
        "Waiting for approval".to_string()
    } else if working {
        "Building".to_string()
    } else if state.desk.is_empty() {
        "Ready".to_string()
    } else {
        "Draft".to_string()
    };

    let refs: Vec<(&str, &str, Option<&str>)> = state
        .studying
        .saved
        .iter()
        .take(4)
        .map(|r| (r.title.as_str(), r.take.as_str(), r.strip_path.as_deref()))
        .collect();

    let duration_secs = state
        .scenes
        .first()
        .map(|s| s.duration_secs)
        .unwrap_or(state.project.duration_secs)
        .max(state.project.duration_secs)
        .max(1.0);

    let spec_line = if state.project.width > 0 && state.project.height > 0 {
        format!(
            "{}x{}   {} FPS   {}",
            state.project.width,
            state.project.height,
            state.project.fps.max(24),
            format_duration(duration_secs)
        )
    } else {
        format_duration(duration_secs)
    };

    SlateContent {
        headline,
        subtitle,
        status_word,
        is_access,
        access_places,
        sound,
        picture,
        refs,
        plan,
        duration_secs,
        spec_line,
    }
}

/// Filters noisy inline shell commands out of the hero subtitle so the stage reads cleanly.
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

/// Renders the live Director's Slate when the video has no rendered visual layer yet.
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
    let pal = SlatePalette::of(theme);
    let working = state.voice.working || state.crew.iter().any(|c| c.working);
    let live_anim = working && !state.held && !state.settings.reduce_motion;
    let draft_wait = state
        .plan_progress
        .as_ref()
        .is_some_and(|p| p.awaiting_approval);
    let content = collect_slate(state, working);
    let zoom = (frame_w / 960.0).clamp(0.72, 1.24);
    let pad = (frame_w * 0.032).clamp(16.0, 34.0);
    let gap = (frame_w * 0.018).clamp(12.0, 20.0);
    let show_rail = frame_w >= SPLIT_MIN_W && content.plan.is_some();
    let show_refs = frame_h >= REF_STRIP_MIN_H && !content.refs.is_empty();

    let hero = render_hero_card(
        &content, pal, fonts, zoom, live_anim, draft_wait, state.held,
    );
    let mut upper = div()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex()
        .flex_row()
        .gap(px(gap))
        .child(hero);

    if show_rail && let Some(plan) = content.plan {
        let rail_w = (frame_w * 0.34).clamp(210.0, 330.0);
        upper = upper.child(render_plan_rail(
            plan, rail_w, pal, fonts, zoom, live_anim, state.held,
        ));
    }

    let mut root = div()
        .size_full()
        .bg(pal.stage)
        .p(px(pad))
        .flex()
        .flex_col()
        .gap(px(gap))
        .relative()
        .child(upper);

    if show_refs {
        root = root.child(render_ref_strip(&content.refs, pal, fonts, zoom, frame_h));
    }

    root = root.child(render_beat_ruler(
        content.duration_secs,
        pal,
        fonts,
        zoom,
        live_anim,
        draft_wait,
    ));

    Some(root)
}

/// Hero focal card framed by kino's hardware optical luminous bezel (calm 7s orbit, zero
/// cheap radar sweeps, zero purple). Shows the live action headline, sound waveform, and
/// picture preview if one was opened.
fn render_hero_card(
    content: &SlateContent<'_>,
    pal: SlatePalette,
    fonts: &BundledFonts,
    zoom: f32,
    live_anim: bool,
    draft_wait: bool,
    held: bool,
) -> Div {
    let radius = 14.0;
    let bezel_active = live_anim || draft_wait;
    let bezel_strength = if draft_wait {
        0.9
    } else if live_anim {
        0.72
    } else {
        0.0
    };
    let dark = pal.dark;
    let status_bar_color = if held || draft_wait || content.is_access {
        pal.amber
    } else if live_anim {
        pal.ok
    } else {
        pal.faint
    };
    let headline_size = match content.headline.chars().count() {
        0..=44 => 30.0,
        45..=90 => 24.0,
        _ => 19.0,
    } * zoom;

    let top_row = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .w(px(18.0))
                        .h(px(2.5))
                        .rounded(px(999.0))
                        .bg(status_bar_color),
                )
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(12.0 * zoom))
                        .text_color(if held || draft_wait || content.is_access {
                            pal.amber
                        } else {
                            pal.dim
                        })
                        .child(crate::motion::text_swap(
                            "slate-status-word",
                            content.status_word.clone(),
                        )),
                ),
        )
        .child(
            div()
                .font_family(fonts.code_mono.clone())
                .text_size(px(11.0 * zoom))
                .text_color(pal.dim)
                .whitespace_nowrap()
                .child(content.spec_line.clone()),
        );

    let mut main_body = div()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(10.0 * zoom))
        .child(
            div()
                .font_family(fonts.display.clone())
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(headline_size))
                .line_height(relative(1.12))
                .text_color(pal.ink)
                .line_clamp(3)
                .child(crate::motion::key_fade(
                    "slate-headline",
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
        main_body = main_body.child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(13.5 * zoom))
                .line_height(relative(1.4))
                .text_color(pal.dim)
                .line_clamp(2)
                .child(content.subtitle.clone()),
        );
    }
    if content.is_access && !content.access_places.is_empty() {
        main_body = main_body.child(
            div()
                .text_size(px(12.5 * zoom))
                .text_color(pal.amber)
                .child("macOS may ask you to allow kino."),
        );
    }

    let footer = if let Some((name, path)) = &content.picture {
        div()
            .w_full()
            .h(px(64.0 * zoom))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.0))
            .p(px(6.0))
            .rounded(px(9.0))
            .bg(pal.card_soft)
            .border_1()
            .border_color(pal.border)
            .child(
                div()
                    .h_full()
                    .w(px(96.0 * zoom))
                    .rounded(px(6.0))
                    .overflow_hidden()
                    .flex_shrink_0()
                    .child(
                        img(PathBuf::from(path))
                            .size_full()
                            .object_fit(ObjectFit::Cover),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family(fonts.code_mono.clone())
                    .text_size(px(11.5 * zoom))
                    .text_color(pal.ink)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(name.clone()),
            )
    } else if let Some((track_name, peaks)) = &content.sound {
        let wave_h = (44.0 * zoom).clamp(28.0, 56.0);
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .font_family(fonts.code_mono.clone())
                    .text_size(px(11.5 * zoom))
                    .text_color(pal.dim)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(track_name.clone()),
            )
            .child(live_waveform(
                "slate-sound-wave",
                peaks.clone(),
                wave_h,
                pal.ok,
                live_anim,
            ))
    } else {
        // Subtle living studio pulse waveform while prepping before audio is attached.
        let wave_h = (32.0 * zoom).clamp(20.0, 40.0);
        live_waveform(
            "slate-ambient-wave",
            Vec::new(),
            wave_h,
            if draft_wait || held {
                pal.amber
            } else {
                pal.dim
            },
            live_anim,
        )
    };

    div()
        .flex_1()
        .min_w_0()
        .h_full()
        .rounded(px(radius))
        .bg(pal.card)
        .border_1()
        .border_color(if draft_wait {
            pal.amber.opacity(0.45)
        } else {
            pal.border
        })
        .overflow_hidden()
        .relative()
        .when(bezel_active, |d| {
            let (surf_top, surf_bot) = if dark {
                (hex(0x11151f), hex(0x0b0e15))
            } else {
                (hex(0xffffff), hex(0xf4f6fa))
            };
            d.child(div().absolute().inset_0().child(crate::motion::loop_canvas(
                "slate-hero-bezel",
                true,
                move |bounds, age, still, window| {
                    crate::components::paint_luminous_bezel_frame(
                        bounds,
                        radius,
                        age,
                        still,
                        bezel_strength,
                        dark,
                        surf_top,
                        surf_bot,
                        window,
                    );
                },
            )))
        })
        .child(
            div()
                .relative()
                .size_full()
                .p(px((22.0 * zoom).clamp(16.0, 30.0)))
                .flex()
                .flex_col()
                .justify_between()
                .gap(px(12.0 * zoom))
                .child(top_row)
                .child(main_body)
                .child(footer),
        )
}

/// Live audio/ambient waveform rendered purely with solid quads inside `loop_canvas`
/// (zero gradients, zero radar sweeps, zero idle frames when paused or under Reduce Motion).
fn live_waveform(id: &'static str, peaks: Vec<f32>, height: f32, color: Hsla, active: bool) -> Div {
    let bars_count = 64usize;
    let seed: Vec<f32> = if peaks.is_empty() {
        (0..bars_count)
            .map(|i| {
                let x = i as f32 / bars_count as f32;
                let env = (x * std::f32::consts::PI).sin().powf(0.75);
                let shape = 0.35
                    + 0.35 * (i as f32 * 0.61).sin().abs()
                    + 0.30 * (i as f32 * 1.13).cos().abs();
                (env * shape).clamp(0.12, 0.95)
            })
            .collect()
    } else {
        crate::desk::wave_bars(&peaks, bars_count)
    };
    div()
        .w_full()
        .h(px(height))
        .child(crate::motion::loop_canvas(
            id,
            active,
            move |bounds, age, still, window| {
                if seed.is_empty() {
                    return;
                }
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                let step = w / seed.len() as f32;
                let bar_w = (step * 0.54).max(1.5);
                let mid = h * 0.5;
                let t = if still { 0.0 } else { age.unwrap_or(0.0) };
                for (i, base) in seed.iter().enumerate() {
                    let mod_val = if active && !still {
                        0.72 + 0.28 * (t * 2.8 + i as f32 * 0.34).sin()
                    } else {
                        0.82
                    };
                    let amp = (base * mod_val).clamp(0.08, 1.0);
                    let bar_h = (amp * h).max(2.0);
                    let alpha = 0.24 + 0.58 * amp;
                    window.paint_quad(gpui::fill(
                        Bounds::new(
                            point(
                                bounds.origin.x + px(i as f32 * step),
                                bounds.origin.y + px(mid - bar_h * 0.5),
                            ),
                            size(px(bar_w), px(bar_h)),
                        ),
                        color.opacity(alpha),
                    ));
                }
            },
        ))
}

/// Ordered plan roadmap rail on the right of the slate. Active step uses a crisp bar highlight
/// and smooth entrance transitions; completed steps fill cleanly; awaiting approval shows amber.
fn render_plan_rail(
    plan: &PlanProgress,
    width: f32,
    pal: SlatePalette,
    fonts: &BundledFonts,
    zoom: f32,
    live_anim: bool,
    held: bool,
) -> Div {
    let draft = plan.awaiting_approval;
    let active_idx = plan.steps.iter().position(|s| !s.done);
    let accent = if held || draft { pal.amber } else { pal.ok };
    let pct = if draft {
        0.05
    } else if plan.total == 0 {
        0.0
    } else if plan.done >= plan.total {
        1.0
    } else {
        ((plan.done as f32 + 0.25) / plan.total as f32).clamp(0.08, 1.0)
    };

    let mut steps_col = div()
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_hidden()
        .flex()
        .flex_col()
        .justify_start()
        .gap(px((3.0 * zoom).clamp(2.0, 5.0)));

    for (idx, step) in plan.steps.iter().enumerate() {
        let is_active = active_idx == Some(idx);
        let mark_color = if step.done {
            pal.ok.opacity(0.65)
        } else if is_active {
            accent
        } else {
            pal.faint.opacity(0.55)
        };
        let row_bg = if is_active {
            accent.opacity(if pal.dark { 0.14 } else { 0.11 })
        } else {
            gpui::transparent_black()
        };
        let text_color = if step.done {
            pal.dim
        } else if is_active {
            pal.ink
        } else {
            pal.dim
        };
        let num = format!("{:02}", idx + 1);
        let row = div()
            .w_full()
            .flex_shrink_0()
            .px(px(8.0))
            .py(px((4.0 * zoom).clamp(3.0, 6.0)))
            .rounded(px(6.0))
            .bg(row_bg)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .w(px(18.0))
                    .flex_shrink_0()
                    .font_family(fonts.code_mono.clone())
                    .text_size(px(10.0 * zoom))
                    .text_color(mark_color)
                    .child(num),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family(fonts.display.clone())
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(11.5 * zoom))
                    .line_height(relative(1.2))
                    .text_color(text_color)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(step.text.clone()),
            );

        steps_col = steps_col.child(
            crate::motion::entrance(SharedString::from(format!("slate-step-{idx}")), row)
                .rise(3.0)
                .delay(Duration::from_millis(30 * idx as u64)),
        );
    }

    let progress_bar = crate::motion::tween("slate-plan-progress", pct, move |eased| {
        let p = eased.clamp(0.0, 1.0);
        div()
            .w_full()
            .h(px(3.0))
            .rounded(px(999.0))
            .bg(pal.border)
            .overflow_hidden()
            .child(div().h_full().w(relative(p)).rounded(px(999.0)).bg(accent))
    })
    .duration(crate::motion::MotionSpec::PANEL_GLIDE);

    let step_label = if draft {
        format!("Draft ({})", plan.total)
    } else if live_anim {
        format!("{} / {}", (plan.done + 1).min(plan.total), plan.total)
    } else {
        format!("{} / {}", plan.done, plan.total)
    };

    div()
        .w(px(width))
        .flex_shrink_0()
        .h_full()
        .p(px((16.0 * zoom).clamp(12.0, 22.0)))
        .rounded(px(14.0))
        .bg(pal.card)
        .border_1()
        .border_color(if draft {
            pal.amber.opacity(0.4)
        } else {
            pal.border
        })
        .flex()
        .flex_col()
        .gap(px(10.0 * zoom))
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(12.5 * zoom))
                        .text_color(pal.ink)
                        .child("Plan"),
                )
                .child(
                    div()
                        .font_family(fonts.code_mono.clone())
                        .text_size(px(11.0 * zoom))
                        .text_color(if draft { pal.amber } else { pal.dim })
                        .child(step_label),
                ),
        )
        .child(progress_bar)
        .child(steps_col)
}

/// Real saved reference contact-sheet strips arranged cleanly along the bottom of the slate.
fn render_ref_strip(
    refs: &[(&str, &str, Option<&str>)],
    pal: SlatePalette,
    fonts: &BundledFonts,
    zoom: f32,
    frame_h: f32,
) -> Div {
    let strip_h = (frame_h * 0.21).clamp(76.0, 128.0);
    let mut row = div()
        .w_full()
        .h(px(strip_h))
        .flex_shrink_0()
        .flex()
        .flex_row()
        .gap(px(10.0 * zoom));

    for (ix, (title, take, strip_path)) in refs.iter().enumerate() {
        let mut tile = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .rounded(px(10.0))
            .bg(pal.card)
            .border_1()
            .border_color(pal.border)
            .overflow_hidden()
            .flex()
            .flex_col();

        if let Some(path) = strip_path {
            tile = tile.child(
                div().flex_1().min_h_0().w_full().overflow_hidden().child(
                    img(PathBuf::from(*path))
                        .size_full()
                        .object_fit(ObjectFit::Cover),
                ),
            );
        } else {
            tile = tile.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .p(px(10.0))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .font_family(fonts.display.clone())
                            .text_size(px(11.0 * zoom))
                            .line_height(relative(1.3))
                            .text_color(pal.dim)
                            .line_clamp(2)
                            .child((*take).to_string()),
                    ),
            );
        }

        tile = tile.child(
            div()
                .w_full()
                .px(px(9.0))
                .py(px(5.0))
                .border_t_1()
                .border_color(pal.border)
                .font_family(fonts.code_mono.clone())
                .text_size(px(10.5 * zoom))
                .text_color(pal.ink)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child((*title).to_string()),
        );

        row = row.child(
            crate::motion::entrance(SharedString::from(format!("slate-ref-{ix}-{title}")), tile)
                .rise(6.0)
                .delay(Duration::from_millis(REF_STAGGER_MS * ix as u64)),
        );
    }
    row
}

/// Living miniature beat/duration ruler anchored to the bottom edge of the slate.
/// Uses solid quads only inside `loop_canvas` (zero gradients, zero radar sweeps).
fn render_beat_ruler(
    duration_secs: f64,
    pal: SlatePalette,
    fonts: &BundledFonts,
    zoom: f32,
    live_anim: bool,
    draft_wait: bool,
) -> Div {
    let accent = if draft_wait { pal.amber } else { pal.ok };
    let tick_ink = pal.border_strong;
    let total_ticks = 32usize;
    let end_label = format_duration(duration_secs);

    div()
        .w_full()
        .h(px(26.0 * zoom))
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(
            div()
                .font_family(fonts.code_mono.clone())
                .text_size(px(10.5 * zoom))
                .text_color(pal.dim)
                .flex_shrink_0()
                .child("0:00"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h(px(16.0))
                .relative()
                .child(crate::motion::loop_canvas(
                    "slate-beat-ruler",
                    live_anim,
                    move |bounds, age, still, window| {
                        let w = f32::from(bounds.size.width);
                        let h = f32::from(bounds.size.height);
                        let base_y = bounds.origin.y + px(h - 1.0);
                        window.paint_quad(gpui::fill(
                            Bounds::new(point(bounds.origin.x, base_y), size(px(w), px(1.0))),
                            tick_ink,
                        ));
                        let step = w / total_ticks as f32;
                        for i in 0..=total_ticks {
                            let major = i % 8 == 0;
                            let medium = i % 4 == 0;
                            let th = if major {
                                h * 0.85
                            } else if medium {
                                h * 0.52
                            } else {
                                h * 0.28
                            };
                            let x = bounds.origin.x + px((i as f32 * step).min(w - 1.0));
                            window.paint_quad(gpui::fill(
                                Bounds::new(
                                    point(x, bounds.origin.y + px(h - th)),
                                    size(px(1.0), px(th)),
                                ),
                                tick_ink.opacity(if major { 0.9 } else { 0.48 }),
                            ));
                        }
                        if live_anim && !still {
                            let t = age.unwrap_or(0.0);
                            let frac = (t / 9.0).fract();
                            let sx = bounds.origin.x + px(w * frac);
                            window.paint_quad(gpui::fill(
                                Bounds::new(point(sx, bounds.origin.y), size(px(2.0), px(h))),
                                accent.opacity(0.85),
                            ));
                        }
                    },
                )),
        )
        .child(
            div()
                .font_family(fonts.code_mono.clone())
                .text_size(px(10.5 * zoom))
                .text_color(pal.dim)
                .flex_shrink_0()
                .child(end_label),
        )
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
    fn format_duration_handles_whole_and_fractional_seconds() {
        assert_eq!(format_duration(0.0), "0:00");
        assert_eq!(format_duration(45.0), "0:45");
        assert_eq!(format_duration(46.6), "0:46.6");
        assert_eq!(format_duration(75.0), "1:15");
    }

    #[test]
    fn looks_noisy_command_filters_shell_invocations() {
        assert!(looks_noisy_command("/usr/bin/python3 -c 'print(1)'"));
        assert!(looks_noisy_command("mkdir -p /tmp/clipcheck && ls"));
        assert!(!looks_noisy_command("godspeed_intro.mp4"));
    }
}
