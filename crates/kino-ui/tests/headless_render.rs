//! Main-thread headless Metal render test for `kino-ui` shared design system primitives
//! and bundled `.ttf` font registration in both Dark and Light themes.

use std::fs;
use std::sync::{Arc, Mutex};

use gpui::{Context, FontWeight, Render, Window, div, prelude::*, px};
use kino_ui::{
    AppState, BundledFonts, ChipTone, FONT_CODE_MONO, FONT_DISPLAY, FONT_MONO, Geometry, KinoTheme,
    ThemeMode, badge_chip, capture_headless_png, card_panel, compact_button, icon_button,
    segment_item, segmented_control, setting_row, solid_button, timeline_bar, timeline_row_shell,
    top_button, voice_banner, yellow_button,
};

struct DesignSystemShowcase {
    theme: KinoTheme,
    fonts: BundledFonts,
    state: AppState,
}

impl Render for DesignSystemShowcase {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.theme;
        let f = &self.fonts;
        let w = 1160.0;
        let gutter = Geometry::gutter_for_width(w);
        let label_w = Geometry::timeline_label_w_for_width(w);

        div()
            .size_full()
            .bg(t.bg0)
            .text_color(t.fg0)
            .font_family(f.ui_sans.clone())
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .h(px(Geometry::TOPBAR_H))
                    .pl(px(Geometry::MAC_LEFT_PAD))
                    .pr(px(gutter))
                    .border_b_1()
                    .border_color(t.line_soft)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .font_family(f.display.clone())
                                    .text_size(px(Geometry::TEXT_BRAND))
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .child("kino"),
                            )
                            .child(badge_chip("0.9", ChipTone::Neutral, t, f))
                            .child(top_button(
                                "proj",
                                self.state.project.title.clone(),
                                false,
                                t,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(Geometry::GAP))
                            .child(top_button("tl", "Timeline", true, t))
                            .child(top_button("chat", "Chat", true, t))
                            .child(top_button("follow", "Follow agent [x]", true, t))
                            .child(icon_button("theme", "T", false, w, t))
                            .child(solid_button("render", "Render", false, t)),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .px(px(gutter))
                    .py(px(Geometry::INSET))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .overflow_hidden()
                    .child(voice_banner(
                        &self.state.voice,
                        w,
                        false,
                        Some(yellow_button("pick", "Pick A", true, t).into_any_element()),
                        t,
                        f,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(12.0))
                            .child(segmented_control(
                                vec![
                                    segment_item("seg-lib", "Library", true, t),
                                    segment_item("seg-ref", "References", false, t),
                                ],
                                t,
                            ))
                            .child(badge_chip("Agent 1", ChipTone::Agent(0), t, f))
                            .child(badge_chip("Agent 2", ChipTone::Agent(1), t, f))
                            .child(badge_chip("REC", ChipTone::Rec, t, f))
                            .child(badge_chip("Ready", ChipTone::Ok, t, f)),
                    )
                    .child(card_panel(t, false).child(setting_row(
                        "Theme",
                        Some("Switch between dark and light Screening surfaces.".into()),
                        compact_button("toggle-mode", t.mode.label(), false, t),
                        t,
                    )))
                    .child(
                        div()
                            .w_full()
                            .border_1()
                            .border_color(t.line)
                            .bg(t.well)
                            .flex()
                            .flex_col()
                            .children(self.state.layers.iter().map(|layer| {
                                let left_px = (layer.start_secs
                                    / self.state.project.duration_secs)
                                    as f32
                                    * 640.0;
                                let width_px = ((layer.end_secs - layer.start_secs)
                                    / self.state.project.duration_secs)
                                    as f32
                                    * 640.0;
                                timeline_row_shell(
                                    layer.name.clone(),
                                    label_w,
                                    layer.selected,
                                    timeline_bar(
                                        left_px,
                                        width_px,
                                        layer.selected,
                                        layer.active_agent_index,
                                        t,
                                    ),
                                    t,
                                    f,
                                )
                            })),
                    ),
            )
    }
}

fn main() {
    let keep_dir = std::env::var_os("KINO_KEEP_SNAPSHOT_DIR").map(std::path::PathBuf::from);

    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let filename = format!("kino-ui-scaffold-{}.png", mode.label().to_ascii_lowercase());
        let out_path = match &keep_dir {
            Some(dir) => dir.join(&filename),
            None => std::env::temp_dir().join(&filename),
        };
        let captured_fonts = Arc::new(Mutex::new(None::<BundledFonts>));
        let captured_fonts_clone = Arc::clone(&captured_fonts);

        let (w, h) = capture_headless_png(1160.0, 760.0, &out_path, move |fonts, _cx| {
            *captured_fonts_clone.lock().expect("lock fonts") = Some(fonts.clone());
            DesignSystemShowcase {
                theme: KinoTheme::for_mode(mode, false),
                fonts,
                state: AppState::demo_populated(),
            }
        })
        .expect("headless Metal capture");

        assert!(w >= 1160 && h >= 760, "unexpected image dimensions {w}x{h}");
        let meta = fs::metadata(&out_path).expect("snapshot file exists");
        assert!(meta.len() > 2_000, "expected non-empty PNG");

        let fonts = captured_fonts
            .lock()
            .expect("lock fonts")
            .clone()
            .expect("fonts captured");
        assert_eq!(fonts.display.as_ref(), FONT_DISPLAY);
        assert_eq!(fonts.mono.as_ref(), FONT_MONO);
        assert_eq!(fonts.code_mono.as_ref(), FONT_CODE_MONO);

        println!(
            "headless_render [{}]: {}x{} ({} bytes) fonts=[{}, {}, {}]",
            mode.label(),
            w,
            h,
            meta.len(),
            fonts.display,
            fonts.mono,
            fonts.code_mono
        );

        if keep_dir.is_none() {
            let _ = fs::remove_file(&out_path);
        }
    }
}
