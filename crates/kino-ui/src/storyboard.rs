//! In-stage proportional Storyboard filmstrip for `StageMode::Storyboard`.
//!
//! Displays every shot proportionally to its duration inside the stage frame, with shot
//! index badges, a yellow highlight on the selected shot, and an inline shot note bar
//! locked strictly to the stage's left and right edges.

use gpui::{AnyElement, Div, ElementId, FontWeight, SharedString, div, prelude::*, px};

use crate::components::{
    ChipTone, CrystalTone, OpticalMaterial, badge_chip, compact_button, crystal_button,
    hairline_divider, machined_well, optical_drop_shadows, optical_surface_backdrop, page_card,
};
use crate::input::{input_border_color, render_editable_line};
use crate::reach::Reach;
use crate::stage::{StageEvent, StageEventHandler};
use crate::state::{AppState, GoYourVideo, StoryboardShot, format_short_time};
use crate::theme::{BundledFonts, Geometry, KinoTheme};
/// Matte look: the fixed sketch colors on this screen lose their blue tint.
fn hex(color: u32) -> gpui::Hsla {
    crate::theme::matte_neutral(crate::theme::hex(color))
}

/// Same as `hex`, for a color with transparency.
fn hexa(color: u32) -> gpui::Hsla {
    crate::theme::matte_neutral(crate::theme::hexa(color))
}

/// Formats shot durations preserving tenths when non-integer (`4.5s` -> `0:04.5`, `5.0s` -> `0:05`)
/// so individual shot labels always sum accurately to the total storyboard duration.
fn format_shot_duration(secs: f64) -> String {
    let clamped = secs.max(0.0);
    let tenths = (clamped * 10.0).round() as u64;
    if tenths.is_multiple_of(10) {
        format_short_time((tenths / 10) as f64)
    } else {
        let total_secs = tenths / 10;
        let mins = total_secs / 60;
        let rem_secs = total_secs % 60;
        let frac = tenths % 10;
        format!("{mins}:{rem_secs:02}.{frac}")
    }
}

/// Renders the in-stage Storyboard filmstrip and inline shot note area inside `(stage_w, stage_h)`.
pub fn render_storyboard(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
    on_event: Option<&StageEventHandler>,
) -> AnyElement {
    render_storyboard_with_draft(state, theme, fonts, stage_w, stage_h, None, false, on_event)
}

/// Renders the in-stage Storyboard with an optional active note draft and focus indicator.
#[allow(clippy::too_many_arguments)]
pub fn render_storyboard_with_draft(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
    shot_note_draft: Option<&str>,
    note_focused: bool,
    on_event: Option<&StageEventHandler>,
) -> AnyElement {
    let return_cb = on_event.cloned();
    let return_btn = compact_button("board-return", "Your video", false, theme).on_click(
        move |_ev, window, cx| {
            if let Some(handler) = &return_cb {
                handler(StageEvent::ReturnToYourVideo);
            } else {
                window.dispatch_action(Box::new(GoYourVideo), cx);
            }
        },
    );

    if state.storyboard.is_empty() {
        return div()
            .w(px(stage_w))
            .h(px(stage_h))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .child(return_btn)
                    .child(
                        div()
                            .text_size(px(Geometry::TEXT_BODY))
                            .text_color(theme.fg_mid)
                            .child("Storyboard"),
                    ),
            )
            .child(
                page_card(theme, 20.0)
                    .flex_1()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .font_family(fonts.display.clone())
                            .text_size(px(Geometry::TEXT_CHOICE_TITLE))
                            .text_color(theme.fg1)
                            .child("Ask Agent to sketch a storyboard for this video."),
                    ),
            )
            .into_any_element();
    }

    let total_secs: f64 = state
        .storyboard
        .iter()
        .map(|s| s.duration_secs.max(0.2))
        .sum::<f64>()
        .max(0.2);

    let selected_pos = state
        .storyboard
        .iter()
        .position(|s| s.selected)
        .unwrap_or(0);
    let selected_shot = &state.storyboard[selected_pos];
    let shot_count = state.storyboard.len();

    let summary_text = format!(
        "{shot_count} {}, {} total",
        if shot_count == 1 { "shot" } else { "shots" },
        format_shot_duration(total_secs)
    );

    let header = div()
        .w_full()
        .flex_shrink_0()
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
                .gap(px(10.0))
                .child(return_btn)
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .text_size(px(Geometry::TEXT_MONO_META))
                        .text_color(theme.fg_mid)
                        .child(summary_text),
                ),
        )
        .child(badge_chip(
            format!("Shot {} of {shot_count}", selected_shot.index),
            ChipTone::Ok,
            theme,
            fonts,
        ));

    let strip_gap = 10.0;
    let total_gaps = strip_gap * (shot_count.saturating_sub(1) as f32);
    let min_strip_w = (shot_count as f32) * 144.0 + total_gaps;
    let inner_w = (stage_w - 28.0 - total_gaps)
        .max(min_strip_w - total_gaps)
        .max(200.0);
    let widths = compute_proportional_widths(&state.storyboard, total_secs, inner_w);
    let preview_h = (stage_h - 216.0).clamp(92.0, 210.0);

    let filmstrip = machined_well(theme, 20.0)
        .id("storyboard-filmstrip")
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .p(px(14.0))
        .flex()
        .flex_row()
        .items_stretch()
        .gap(px(strip_gap))
        .overflow_x_scroll()
        .children(state.storyboard.iter().enumerate().map(|(idx, shot)| {
            // The picked look eases in and out on each card.
            let pick_id = SharedString::from(format!("board-shot-pick-{}", shot.id));
            let (shot, width, theme, fonts) = (shot.clone(), widths[idx], *theme, fonts.clone());
            let select_cb = on_event.cloned();
            div()
                .w(px(width))
                .h_full()
                .flex()
                .flex_col()
                .child(crate::motion::tween_on(
                    pick_id,
                    shot.selected,
                    move |sel| {
                        render_shot_card(
                            idx,
                            &shot,
                            width,
                            preview_h,
                            sel,
                            &theme,
                            &fonts,
                            select_cb.as_ref(),
                        )
                    },
                ))
        }));

    let note_bar = render_inline_shot_note(
        selected_pos,
        selected_shot,
        shot_note_draft,
        note_focused,
        theme,
        fonts,
        on_event,
    );

    div()
        .w(px(stage_w))
        .h(px(stage_h))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .overflow_hidden()
        .child(header)
        .child(filmstrip)
        .child(note_bar)
        .into_any_element()
}

fn compute_proportional_widths(
    shots: &[StoryboardShot],
    total_secs: f64,
    avail_w: f32,
) -> Vec<f32> {
    let min_w = (avail_w / (shots.len().max(1) as f32)).min(110.0);
    let raw: Vec<f32> = shots
        .iter()
        .map(|s| ((s.duration_secs.max(0.2) / total_secs) as f32 * avail_w).max(min_w))
        .collect();
    let sum: f32 = raw.iter().sum::<f32>().max(1.0);
    raw.into_iter().map(|w| (w / sum) * avail_w).collect()
}

/// One shot card. `sel` is how far the picked look has eased in (0 = not picked, 1 = picked).
#[allow(clippy::too_many_arguments)]
fn render_shot_card(
    idx: usize,
    shot: &StoryboardShot,
    width: f32,
    preview_h: f32,
    sel: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: Option<&StageEventHandler>,
) -> gpui::Stateful<Div> {
    use crate::motion::{mix, mix_shadows};
    let select_cb = on_event.cloned();
    let card_id = ElementId::Name(SharedString::from(format!("board-shot-{idx}")));
    let card_name = format!(
        "Shot {}, {}, {}",
        shot.index,
        shot.title,
        format_shot_duration(shot.duration_secs)
    );
    let card_mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: false,
    };

    let preview_bg = match idx % 3 {
        0 => hex(0x0b0f17),
        1 => hex(0x0f141f),
        _ => hex(0x0c111a),
    };

    // Uniform 24px meta_row height on every shot card so all timestamps share one baseline
    // whether or not a "Note" chip is present.
    let mut meta_row = div()
        .w_full()
        .h(px(24.0))
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(Geometry::TEXT_MONO_META))
                .text_color(theme.fg1)
                .child(format_shot_duration(shot.duration_secs)),
        );

    if shot.note.is_some() {
        meta_row = meta_row.child(badge_chip("Note", ChipTone::Neutral, theme, fonts));
    }

    let lit_badge = OpticalMaterial::AuroFlow(CrystalTone::Sapphire);
    let quiet_badge = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: true,
    };
    let clear = hexa(0x00000000);
    let matte = crate::theme::matte_look();
    // The number's backdrop: one material at rest, both cross-fading while the pick moves.
    let badge_backdrop = |el: Div| {
        if sel <= 0.0 {
            el.child(optical_surface_backdrop(quiet_badge, 8.0, theme))
        } else if sel >= 1.0 {
            el.child(optical_surface_backdrop(lit_badge, 8.0, theme))
        } else {
            let layer = |mat, alpha: f32| {
                div()
                    .absolute()
                    .inset_0()
                    .opacity(alpha)
                    .child(optical_surface_backdrop(mat, 8.0, theme))
            };
            el.child(layer(quiet_badge, 1.0 - sel))
                .child(layer(lit_badge, sel))
        }
    };
    let number_ink = if matte {
        hex(0xf4f7fc)
    } else {
        mix(hex(0xf4f7fc), theme.sapphire_ink, sel)
    };

    {
        div()
            .id(card_id)
            .control(gpui::Role::RadioButton, card_name, theme)
            .aria_selected(sel >= 0.5)
            .size_full()
            .rounded(px(14.0))
            .relative()
            // The border is always there and its color fades in, so picking a card never
            // moves what is inside it.
            .when(!matte, |el| {
                el.border_1()
                    .border_color(mix(clear, theme.sapphire_rim, sel))
            })
            .when(sel > 0.0 && matte, |el| {
                el.bg(mix(clear, theme.fg0.opacity(0.09), sel))
            })
            .when(!matte, |el| {
                el.shadow(mix_shadows(
                    &optical_drop_shadows(card_mat, false, theme),
                    &optical_drop_shadows(card_mat, true, theme),
                    sel,
                ))
            })
            .flex()
            .flex_col()
            .overflow_hidden()
            .cursor_pointer()
            .child(crate::components::surface_wash(14.0, theme))
            .hover({
                let hover_border = if crate::theme::matte_look() {
                    gpui::transparent_black()
                } else {
                    theme.sapphire_rim
                };
                move |s| s.border_color(hover_border)
            })
            .on_click(move |_ev, _window, _cx| {
                if let Some(handler) = &select_cb {
                    handler(StageEvent::SelectStoryboardShot(idx));
                }
            })
            .child(optical_surface_backdrop(card_mat, 14.0, theme))
            // Subtle sapphire active top accent bar
            .child(div().w_full().h(px(2.5)).bg(mix(clear, theme.accent, sel)))
            // Visual frame tile
            .child(
                div()
                    .w_full()
                    .h(px(preview_h))
                    .relative()
                    .bg(preview_bg)
                    .border_b_1()
                    .border_color(theme.line_soft)
                    .overflow_hidden()
                    .flex()
                    .items_end()
                    .p(px(10.0))
                    .child(
                        badge_backdrop(
                            div()
                                .absolute()
                                .top(px(8.0))
                                .left(px(8.0))
                                .w(px(26.0))
                                .h(px(26.0))
                                .rounded(px(8.0))
                                .shadow(mix_shadows(
                                    &optical_drop_shadows(quiet_badge, false, theme),
                                    &optical_drop_shadows(lit_badge, false, theme),
                                    sel,
                                ))
                                .flex()
                                .items_center()
                                .justify_center()
                                .font_family(fonts.display.clone())
                                .text_size(px(Geometry::TEXT_MONO_META))
                                .font_weight(FontWeight::BOLD)
                                // The number sits on the dark shot picture in both themes.
                                .text_color(number_ink),
                        )
                        .child(shot.index.to_string()),
                    )
                    .child(
                        div()
                            .w(px((width * 0.35).clamp(24.0, 80.0)))
                            .h(px(3.0))
                            .rounded(px(999.0))
                            .bg(mix(hexa(0xe8eef844), theme.accent, sel)),
                    ),
            )
            // Shot title and uniform-baseline duration row
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .p(px(10.0))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .gap(px(4.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .font_family(fonts.display.clone())
                            .text_size(px(Geometry::TEXT_ROW_TITLE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg0)
                            .truncate()
                            .child(shot.title.clone()),
                    )
                    .child(meta_row),
            )
    }
}

/// The note button: quiet until the field is in use, then lit. It travels between the two
/// looks with a wipe, and its words cross-fade when they change.
fn note_button(label: &'static str, lit: bool, theme: &KinoTheme) -> gpui::Stateful<Div> {
    let theme = *theme;
    let shadow_of = move |tone: CrystalTone| {
        let mat = match tone {
            CrystalTone::Neutral => OpticalMaterial::LiquidGlass {
                sheet: false,
                over_stage: false,
            },
            _ => OpticalMaterial::AuroFlow(tone),
        };
        optical_drop_shadows(mat, false, &theme)
    };
    let (quiet_shadow, lit_shadow) = (
        shadow_of(CrystalTone::Neutral),
        shadow_of(CrystalTone::Sapphire),
    );
    // One look of the button, filling it, with its own copy of the words.
    let look = move |tone: CrystalTone, id: &'static str| {
        crystal_button(id, "", tone, Geometry::BTN_H, &theme)
            .absolute()
            .inset_0()
            .gap(px(0.0))
            .shadow(Vec::new())
            .child(crate::motion::text_swap(id, label))
    };
    div()
        .id("board-shot-note")
        .control(gpui::Role::Button, label, &theme)
        .relative()
        .h(px(Geometry::BTN_H))
        .px(px(14.0))
        .rounded(px(999.0))
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .flex()
        .items_center()
        .cursor_pointer()
        .child(
            crate::motion::tween_on("board-shot-note-shadow", lit, move |t| {
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(999.0))
                    .shadow(crate::motion::mix_shadows(&quiet_shadow, &lit_shadow, t))
            })
            .durations(
                crate::motion::MotionSpec::ARM_FILL,
                crate::motion::MotionSpec::ARM_EMPTY,
            ),
        )
        // Holds the button's width for the wider word ("Save note" over "Add note"), so the
        // button keeps one size when its label changes; the looks are drawn over it.
        .child(div().opacity(0.0).child("Save note"))
        .child(crate::motion::wipe("board-shot-note-arm", lit, move |_| {
            (
                look(CrystalTone::Neutral, "board-shot-note-quiet"),
                look(CrystalTone::Sapphire, "board-shot-note-lit"),
            )
        }))
}

fn render_inline_shot_note(
    selected_idx: usize,
    shot: &StoryboardShot,
    draft: Option<&str>,
    note_focused: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: Option<&StageEventHandler>,
) -> Div {
    let note_cb = on_event.cloned();
    let focus_cb = on_event.cloned();
    let active_value = if note_focused {
        draft.unwrap_or("")
    } else if let Some(d) = draft.filter(|s| !s.is_empty()) {
        d
    } else {
        shot.note.as_deref().unwrap_or("")
    };
    let placeholder = format!("Write a note for Shot {} ({})...", shot.index, shot.title);
    let has_text = !active_value.trim().is_empty();
    let note_btn_label = if has_text { "Save note" } else { "Add note" };
    let note_btn = note_button(note_btn_label, note_focused || has_text, theme).on_click(
        move |_ev, _window, _cx| {
            if let Some(handler) = &note_cb {
                handler(StageEvent::AddStoryboardShotNote(selected_idx));
            }
        },
    );

    div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .child(hairline_divider(false, true, theme))
        .child(
            div()
                .w_full()
                .min_h(px(46.0))
                .py(px(6.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(badge_chip(
                    format!("Shot {}", shot.index),
                    ChipTone::Neutral,
                    theme,
                    fonts,
                ))
                .child(
                    machined_well(theme, 12.0)
                        .id("board-shot-note-input")
                        .flex_1()
                        .min_w(px(0.0))
                        .h(px(Geometry::BTN_H))
                        .px(px(12.0))
                        .border_1()
                        .border_color(input_border_color(note_focused, theme))
                        .flex()
                        .flex_row()
                        .items_center()
                        .cursor_text()
                        .on_click(move |_ev, _window, _cx| {
                            if let Some(handler) = &focus_cb {
                                handler(StageEvent::FocusStoryboardNote);
                            }
                        })
                        .child(render_editable_line(
                            active_value,
                            &placeholder,
                            note_focused,
                            theme.fg1,
                            theme,
                        )),
                )
                .child(note_btn),
        )
}
