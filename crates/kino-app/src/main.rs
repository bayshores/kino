//! Native macOS GPUI desktop entry point for kino (`kino-app`).
//!
//! Phase 7 builders plug the full Morphing Stage, Slim 3-View Drawer, Topbar, Timeline,
//! Secondary Screens, and Overlays into this binary shell.

use std::path::PathBuf;

use clap::Parser;
use gpui::{
    App, Bounds, Context, FontWeight, Render, TitlebarOptions, Window, WindowBackgroundAppearance,
    WindowBounds, WindowOptions, div, point, prelude::*, px, size,
};
use kino_ui::{
    AppState, BundledFonts, ChipTone, Geometry, KinoTheme, ThemeMode, badge_chip,
    capture_headless_png, register_bundled_fonts, solid_button, top_button, voice_banner,
};

#[derive(Debug, Parser)]
#[command(name = "kino-app", about = "kino native macOS desktop app")]
struct Cli {
    /// Render an offscreen Metal PNG snapshot to this path and exit without opening a window.
    #[arg(long)]
    snapshot: Option<PathBuf>,

    /// Color theme for snapshot or startup (`dark` or `light`).
    #[arg(long, default_value = "dark")]
    theme: String,

    /// Window width in points.
    #[arg(long, default_value_t = 1280.0)]
    width: f32,

    /// Window height in points.
    #[arg(long, default_value_t = 800.0)]
    height: f32,
}

struct AppShellStub {
    state: AppState,
    theme: KinoTheme,
    fonts: BundledFonts,
}

impl AppShellStub {
    fn new(mode: ThemeMode, fonts: BundledFonts) -> Self {
        let mut state = AppState::demo_populated();
        state.settings.theme_mode = mode;
        let theme = KinoTheme::for_mode(mode, state.settings.reduce_transparency);
        Self {
            state,
            theme,
            fonts,
        }
    }
}

impl Render for AppShellStub {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let viewport_w = f32::from(window.viewport_size().width).max(640.0);
        let gutter = Geometry::gutter_for_width(viewport_w);
        let t = &self.theme;
        let f = &self.fonts;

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
                    .pl(px(Geometry::mac_left_pad_for_width(viewport_w, false)))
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
                            .child(badge_chip(
                                self.state.app_version.clone(),
                                ChipTone::Neutral,
                                t,
                                f,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(Geometry::GAP))
                            .child(top_button("follow", "Follow agent [x]", true, t))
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
                    .justify_between()
                    .child(
                        div()
                            .flex_1()
                            .w_full()
                            .bg(t.well)
                            .border_1()
                            .border_color(t.line)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .font_family(f.display.clone())
                                    .text_size(px(Geometry::TEXT_SECTION))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(t.fg0)
                                    .child(self.state.project.title.clone()),
                            ),
                    )
                    .child(voice_banner(
                        &self.state.voice,
                        viewport_w,
                        false,
                        None,
                        t,
                        f,
                    )),
            )
    }
}

fn parse_theme(raw: &str) -> ThemeMode {
    if raw.eq_ignore_ascii_case("light") {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    }
}

fn main() {
    let cli = Cli::parse();
    let mode = parse_theme(&cli.theme);

    if let Some(output) = cli.snapshot {
        match capture_headless_png(cli.width, cli.height, &output, move |fonts, _cx| {
            AppShellStub::new(mode, fonts)
        }) {
            Ok((w, h)) => {
                println!("snapshot saved: {} ({w}x{h})", output.display());
                return;
            }
            Err(err) => {
                eprintln!("snapshot failed: {err}");
                std::process::exit(1);
            }
        }
    }

    gpui_platform::application().run(move |cx: &mut App| {
        let fonts = register_bundled_fonts(cx);
        let bounds = Bounds {
            origin: point(px(60.0), px(60.0)),
            size: size(px(cli.width), px(cli.height)),
        };

        let (tl_x, tl_y) = Geometry::MAC_TRAFFIC_LIGHT_POS;
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("kino".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(tl_x), px(tl_y))),
                }),
                window_background: WindowBackgroundAppearance::Blurred,
                ..Default::default()
            },
            move |_window, cx| cx.new(|_| AppShellStub::new(mode, fonts.clone())),
        )
        .detach_and_log_err(cx);
    });
}
