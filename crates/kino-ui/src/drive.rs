//! Headless interaction runs: play a short script of mouse and key steps against the workspace
//! offscreen and save frames, so hover, press and transition states can be checked without
//! opening a window (`kino-app --snapshot <dir> --drive <script>`).
//!
//! Script: one step per line, `#` starts a comment.
//! `move x y` · `down x y` · `up x y` · `click x y` · `dblclick x y` · `drag x1 y1 x2 y2`
//! · `scroll x y dx dy` · `keys cmd-k escape` · `type some text` · `wait ms` · `shot name`
//! · `strip name frames every_ms` · `state fixture` (this window goes on in another fixture's
//! state, moving there as it would live) · `motion on|off`, `contrast on|off`,
//! `transparency on|off` (whatever the Mac's settings are) · `launch` (the light comes up as in a
//! window that just opened)

use std::path::Path;
use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration;

use gpui::{
    AnyWindowHandle, App, AppContext, HeadlessAppContext, KeyUpEvent, Keystroke, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta,
    ScrollEvent, point, px, size,
};

use crate::fixtures::{FixturePictures, check_fixture_name, fixture};
use crate::shell::{KinoWorkspaceView, register_workspace_keybindings};
use crate::state::AppState;
use crate::theme::register_bundled_fonts;

/// One step of a headless interaction script.
#[derive(Clone, Debug, PartialEq)]
pub enum DriveStep {
    Move(f32, f32),
    Down(f32, f32),
    Up(f32, f32),
    Click(f32, f32),
    RightClick(f32, f32),
    DoubleClick(f32, f32),
    Drag(f32, f32, f32, f32),
    Scroll(f32, f32, f32, f32),
    Keys(String),
    Type(String),
    Wait(u64),
    Shot(String),
    Strip {
        name: String,
        frames: u32,
        every_ms: u64,
    },
    /// Shows another fixture's state in the same window.
    State(String),
    /// Runs or stops the app's motion.
    Motion(bool),
    /// macOS "Increase contrast".
    Contrast(bool),
    /// The opposite of macOS "Reduce transparency".
    Transparency(bool),
    /// Brings the light up from the dark, as when the app's own window opens.
    Launch,
}

/// Parses a script; returns the first bad line as the error.
pub fn parse_drive_script(source: &str) -> Result<Vec<DriveStep>, String> {
    let mut steps = Vec::new();
    for (index, raw) in source.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (verb, rest) = line.split_once(' ').unwrap_or((line, ""));
        let rest = rest.trim();
        let nums: Vec<f32> = rest
            .split_whitespace()
            .filter_map(|n| n.parse().ok())
            .collect();
        let bad = || format!("line {}: cannot read \"{line}\"", index + 1);
        let step = match (verb, nums.as_slice()) {
            ("move", [x, y]) => DriveStep::Move(*x, *y),
            ("down", [x, y]) => DriveStep::Down(*x, *y),
            ("up", [x, y]) => DriveStep::Up(*x, *y),
            ("click", [x, y]) => DriveStep::Click(*x, *y),
            ("rclick", [x, y]) => DriveStep::RightClick(*x, *y),
            ("dblclick", [x, y]) => DriveStep::DoubleClick(*x, *y),
            ("drag", [x1, y1, x2, y2]) => DriveStep::Drag(*x1, *y1, *x2, *y2),
            ("scroll", [x, y, dx, dy]) => DriveStep::Scroll(*x, *y, *dx, *dy),
            ("wait", [ms]) => DriveStep::Wait(*ms as u64),
            ("keys", _) if !rest.is_empty() => DriveStep::Keys(rest.to_string()),
            ("type", _) if !rest.is_empty() => DriveStep::Type(rest.to_string()),
            ("shot", _) if !rest.is_empty() => DriveStep::Shot(rest.to_string()),
            ("launch", []) if rest.is_empty() => DriveStep::Launch,
            ("motion", _) if rest == "on" || rest == "off" => DriveStep::Motion(rest == "on"),
            ("contrast", _) if rest == "on" || rest == "off" => DriveStep::Contrast(rest == "on"),
            ("transparency", _) if rest == "on" || rest == "off" => {
                DriveStep::Transparency(rest == "on")
            }
            ("state", _) if !rest.is_empty() => {
                check_fixture_name(rest).map_err(|err| format!("line {}: {err}", index + 1))?;
                DriveStep::State(rest.to_string())
            }
            ("strip", _) => {
                let mut parts = rest.split_whitespace();
                let name = parts.next().ok_or_else(bad)?.to_string();
                let frames = parts.next().and_then(|n| n.parse().ok()).ok_or_else(bad)?;
                let every_ms = parts.next().and_then(|n| n.parse().ok()).ok_or_else(bad)?;
                DriveStep::Strip {
                    name,
                    frames,
                    every_ms,
                }
            }
            _ => return Err(bad()),
        };
        steps.push(step);
    }
    Ok(steps)
}

/// Plays `steps` against a workspace built from `state` and writes each `shot` and `strip`
/// frame as a PNG into `out_dir`. Returns the files written. Animations run on the real clock,
/// so `wait` and `strip` sleep. Must be called on the macOS main thread.
pub fn drive_workspace(
    state: AppState,
    width: f32,
    height: f32,
    steps: &[DriveStep],
    out_dir: &Path,
) -> Result<Vec<String>, String> {
    drive_workspace_with(
        state,
        width,
        height,
        steps,
        out_dir,
        FixturePictures::default(),
        |_, _| {},
    )
}

/// Draws the workspace offscreen once per state in one window (motion settled, no pictures
/// saved) and gives where the `remember_place` element `key` was drawn each time; `None` when it
/// was not drawn. Used to check that a menu keeps its place across hover and pick states.
pub fn places_across_states(
    states: Vec<AppState>,
    width: f32,
    height: f32,
    key: &str,
) -> Result<Vec<Option<gpui::Bounds<gpui::Pixels>>>, String> {
    let mut states = states.into_iter();
    let Some(first) = states.next() else {
        return Ok(Vec::new());
    };
    let text_system = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || {
        gpui_platform::current_headless_renderer()
    });
    cx.update(|cx| cx.set_reduce_motion(true));
    let window: AnyWindowHandle = cx
        .open_window(size(px(width), px(height)), move |_, cx: &mut App| {
            let fonts = register_bundled_fonts(cx);
            cx.new(|cx| {
                register_workspace_keybindings(cx);
                KinoWorkspaceView::new(first, fonts, None, cx)
            })
        })
        .map_err(|err| format!("open headless window: {err}"))?
        .into();
    let mut places = Vec::new();
    let mut next = None;
    loop {
        if let Some(state) = next.take() {
            with_view(&mut cx, window, |view, cx| {
                view.state = state;
                cx.notify();
            })?;
        }
        crate::motion::forget_place(key);
        draw(&mut cx, window)?;
        places.push(crate::motion::remembered_place(key));
        match states.next() {
            Some(state) => next = Some(state),
            None => return Ok(places),
        }
    }
}

/// The same, with the `--picture` files and a step that prepares the view before the first frame
/// (for example attaching the engine link, so the script plays on a real workspace folder).
pub fn drive_workspace_with(
    state: AppState,
    width: f32,
    height: f32,
    steps: &[DriveStep],
    out_dir: &Path,
    pictures: FixturePictures,
    prepare: impl FnOnce(&mut KinoWorkspaceView, &mut gpui::Context<KinoWorkspaceView>) + 'static,
) -> Result<Vec<String>, String> {
    std::fs::create_dir_all(out_dir).map_err(|err| format!("create output folder: {err}"))?;
    let text_system = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || {
        gpui_platform::current_headless_renderer()
    });
    let first_pictures = pictures.clone();
    let window: AnyWindowHandle = cx
        .open_window(size(px(width), px(height)), move |window, cx: &mut App| {
            // A script plays a person at the app, so its window is the active one.
            window.activate_window();
            let fonts = register_bundled_fonts(cx);
            cx.new(|cx| {
                register_workspace_keybindings(cx);
                let mut view = KinoWorkspaceView::new(state, fonts, None, cx);
                first_pictures.apply(&mut view, cx);
                prepare(&mut view, cx);
                view
            })
        })
        .map_err(|err| format!("open headless window: {err}"))?
        .into();

    // Every animation follows this clock, so a strip's pictures are exact steps apart.
    let clock = crate::motion::hold_clock();
    let mut written = Vec::new();
    draw(&mut cx, window)?;
    for step in steps {
        match step {
            DriveStep::Move(x, y) => send(&mut cx, window, mouse_move(*x, *y, None))?,
            DriveStep::Down(x, y) => {
                send(&mut cx, window, mouse_move(*x, *y, None))?;
                send(&mut cx, window, mouse_down(*x, *y))?;
            }
            DriveStep::Up(x, y) => {
                send(&mut cx, window, mouse_move(*x, *y, Some(MouseButton::Left)))?;
                send(&mut cx, window, mouse_up(*x, *y))?;
            }
            DriveStep::Click(x, y) => {
                send(&mut cx, window, mouse_move(*x, *y, None))?;
                send(&mut cx, window, mouse_down(*x, *y))?;
                send(&mut cx, window, mouse_up(*x, *y))?;
            }
            DriveStep::RightClick(x, y) => {
                send(&mut cx, window, mouse_move(*x, *y, None))?;
                send(
                    &mut cx,
                    window,
                    mouse_down_button(*x, *y, MouseButton::Right, 1),
                )?;
                send(
                    &mut cx,
                    window,
                    mouse_up_button(*x, *y, MouseButton::Right, 1),
                )?;
            }
            DriveStep::DoubleClick(x, y) => {
                send(&mut cx, window, mouse_move(*x, *y, None))?;
                send(&mut cx, window, mouse_down_count(*x, *y, 2))?;
                send(&mut cx, window, mouse_up_count(*x, *y, 2))?;
            }
            DriveStep::Drag(x1, y1, x2, y2) => {
                send(&mut cx, window, mouse_move(*x1, *y1, None))?;
                send(&mut cx, window, mouse_down(*x1, *y1))?;
                let dx = x2 - x1;
                let dy = y2 - y1;
                let dist = (dx * dx + dy * dy).sqrt();
                if dist > 4.0 {
                    // First move crosses GPUI's 2px DRAG_THRESHOLD to start the drag.
                    let step = 4.0 / dist;
                    send(
                        &mut cx,
                        window,
                        mouse_move(x1 + dx * step, y1 + dy * step, Some(MouseButton::Left)),
                    )?;
                }
                send(
                    &mut cx,
                    window,
                    mouse_move(*x2, *y2, Some(MouseButton::Left)),
                )?;
                send(&mut cx, window, mouse_up(*x2, *y2))?;
            }
            DriveStep::Scroll(x, y, dx, dy) => send(
                &mut cx,
                window,
                PlatformInput::Scroll(ScrollEvent {
                    position: point(px(*x), px(*y)),
                    delta: ScrollDelta::Pixels(point(px(*dx), px(*dy))),
                    ..Default::default()
                }),
            )?,
            DriveStep::Keys(keys) => {
                for key in keys.split_whitespace() {
                    // The parser wants text that lives for the whole run; a script is a few keys.
                    let owned: &'static str = Box::leak(key.to_string().into_boxed_str());
                    let keystroke =
                        Keystroke::parse(owned).map_err(|err| format!("key \"{key}\": {err}"))?;
                    press(&mut cx, window, keystroke)?;
                }
            }
            DriveStep::Type(text) => {
                for ch in text.chars() {
                    let key = if ch == ' ' {
                        "space".to_string()
                    } else {
                        ch.to_string()
                    };
                    let keystroke = Keystroke {
                        modifiers: Modifiers::default(),
                        key,
                        key_char: Some(ch.to_string()),
                    };
                    press(&mut cx, window, keystroke)?;
                }
            }
            DriveStep::State(name) => {
                let state = fixture(name)?;
                let pictures = pictures.clone();
                with_view(&mut cx, window, move |view, cx| {
                    view.swap_state(state, cx);
                    pictures.apply(view, cx);
                })?;
                draw(&mut cx, window)?;
            }
            DriveStep::Launch => {
                with_view(&mut cx, window, |view, cx| {
                    view.rise_from_dark();
                    cx.notify();
                })?;
                draw(&mut cx, window)?;
            }
            DriveStep::Motion(on) => {
                let reduce = !*on;
                cx.update(|cx| cx.set_reduce_motion(reduce));
                with_view(&mut cx, window, move |view, cx| {
                    view.state.settings.reduce_motion = reduce;
                    cx.notify();
                })?;
                draw(&mut cx, window)?;
            }
            DriveStep::Contrast(on) => {
                let on = *on;
                with_view(&mut cx, window, move |view, cx| {
                    view.state.settings.increase_contrast = on;
                    cx.notify();
                })?;
                draw(&mut cx, window)?;
            }
            DriveStep::Transparency(on) => {
                let reduce = !*on;
                with_view(&mut cx, window, move |view, cx| {
                    view.state.settings.reduce_transparency = reduce;
                    cx.notify();
                })?;
                draw(&mut cx, window)?;
            }
            DriveStep::Wait(ms) => {
                pass(&mut cx, window, &clock, *ms)?;
            }
            DriveStep::Shot(name) => {
                written.push(save(&mut cx, window, out_dir, name)?);
            }
            DriveStep::Strip {
                name,
                frames,
                every_ms,
            } => {
                // Writing a PNG takes longer than a frame, so the frames are held in memory and
                // written after the last one. Each file name ends with the time since the strip
                // began, so a transition's speed can be read from the names.
                let began = crate::motion::now();
                let mut held = Vec::new();
                for frame in 0..*frames {
                    // `pass` ends with a drawn frame, so only a strip's first frame needs one.
                    if frame == 0 || *every_ms == 0 {
                        draw(&mut cx, window)?;
                    } else {
                        pass(&mut cx, window, &clock, *every_ms)?;
                    }
                    let at_ms = crate::motion::since(began).as_millis();
                    let image = cx
                        .capture_screenshot(window)
                        .map_err(|err| format!("capture: {err}"))?;
                    held.push((frame, at_ms, image));
                }
                for (frame, at_ms, image) in held {
                    let path = out_dir.join(format!("{name}-{frame:02}-{at_ms}ms.png"));
                    image
                        .save(&path)
                        .map_err(|err| format!("write {}: {err}", path.display()))?;
                    written.push(path.display().to_string());
                }
            }
        }
    }
    Ok(written)
}

/// Changes the workspace view the window shows.
fn with_view(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    change: impl FnOnce(&mut KinoWorkspaceView, &mut gpui::Context<KinoWorkspaceView>),
) -> Result<(), String> {
    cx.update_window(window, |root, _, cx| {
        let view = root
            .downcast::<KinoWorkspaceView>()
            .map_err(|_| "the window does not show the workspace".to_string())?;
        view.update(cx, change);
        Ok(())
    })
    .map_err(|err| format!("set state: {err}"))?
}

fn mouse_move(x: f32, y: f32, pressed_button: Option<MouseButton>) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent {
        position: point(px(x), px(y)),
        pressed_button,
        modifiers: Modifiers::default(),
    })
}

fn mouse_down(x: f32, y: f32) -> PlatformInput {
    mouse_down_count(x, y, 1)
}

fn mouse_down_count(x: f32, y: f32, click_count: usize) -> PlatformInput {
    mouse_down_button(x, y, MouseButton::Left, click_count)
}

fn mouse_down_button(x: f32, y: f32, button: MouseButton, click_count: usize) -> PlatformInput {
    PlatformInput::MouseDown(MouseDownEvent {
        position: point(px(x), px(y)),
        modifiers: Modifiers::default(),
        button,
        click_count,
        first_mouse: false,
    })
}

fn mouse_up(x: f32, y: f32) -> PlatformInput {
    mouse_up_count(x, y, 1)
}

fn mouse_up_count(x: f32, y: f32, click_count: usize) -> PlatformInput {
    mouse_up_button(x, y, MouseButton::Left, click_count)
}

fn mouse_up_button(x: f32, y: f32, button: MouseButton, click_count: usize) -> PlatformInput {
    PlatformInput::MouseUp(MouseUpEvent {
        position: point(px(x), px(y)),
        modifiers: Modifiers::default(),
        button,
        click_count,
    })
}

/// Sends one input event, then lays the window out again so the next event hits what is shown.
fn send(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    event: PlatformInput,
) -> Result<(), String> {
    cx.update_window(window, |_, window, cx| {
        window.dispatch_event(event, cx);
    })
    .map_err(|err| format!("send event: {err}"))?;
    draw(cx, window)
}

fn press(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    keystroke: Keystroke,
) -> Result<(), String> {
    cx.update_window(window, |_, window, cx| {
        press_and_release(window, keystroke, cx)
    })
    .map_err(|err| format!("send key: {err}"))?;
    draw(cx, window)
}

/// One key pressed and let go, as a person types it: gpui presses a focused button on the key's
/// release (enter or space), so a key down alone never clicks it.
fn press_and_release(window: &mut gpui::Window, keystroke: Keystroke, cx: &mut App) {
    window.dispatch_keystroke(keystroke.clone(), cx);
    window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
}

/// Lets `ms` go by as it does in a real window: timers fire and the window is drawn 60 times a
/// second, so a playing video moves on. The animations move by exactly `ms`; the real sleep only
/// gives the picture and sound workers their time.
fn pass(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    clock: &crate::motion::HeldClock,
    ms: u64,
) -> Result<(), String> {
    let whole = Duration::from_millis(ms);
    let mut told = Duration::ZERO;
    while told < whole {
        let step = Duration::from_millis(16).min(whole - told);
        sleep(step);
        clock.advance(step);
        cx.advance_clock(step);
        told += step;
        draw(cx, window)?;
    }
    Ok(())
}

fn draw(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> Result<(), String> {
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .map_err(|err| format!("draw: {err}"))
}

fn save(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    out_dir: &Path,
    name: &str,
) -> Result<String, String> {
    draw(cx, window)?;
    let image = cx
        .capture_screenshot(window)
        .map_err(|err| format!("capture: {err}"))?;
    let path = out_dir.join(format!("{name}.png"));
    image
        .save(&path)
        .map_err(|err| format!("write {}: {err}", path.display()))?;
    Ok(path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_lines_become_steps_and_a_bad_line_is_named() {
        let steps =
            parse_drive_script("# open the palette\nmove 10 20\nkeys cmd-k\nstrip pal 4 40\n")
                .expect("script");
        assert_eq!(
            steps,
            vec![
                DriveStep::Move(10.0, 20.0),
                DriveStep::Keys("cmd-k".to_string()),
                DriveStep::Strip {
                    name: "pal".to_string(),
                    frames: 4,
                    every_ms: 40
                },
            ]
        );
        assert!(
            parse_drive_script("click 10")
                .unwrap_err()
                .contains("line 1")
        );
        assert_eq!(
            parse_drive_script("motion on\ncontrast on\ntransparency off\nstate waiting\nlaunch")
                .expect("states"),
            vec![
                DriveStep::Motion(true),
                DriveStep::Contrast(true),
                DriveStep::Transparency(false),
                DriveStep::State("waiting".to_string()),
                DriveStep::Launch,
            ]
        );
        let typo = parse_drive_script("motion off\nstate waitin").unwrap_err();
        assert!(typo.contains("line 2") && typo.contains("\"waitin\""));
        assert!(parse_drive_script("motion maybe").is_err());
        let gesture =
            parse_drive_script("drag 100 200 180 200\ndblclick 100 200\n").expect("gesture script");
        assert_eq!(
            gesture,
            vec![
                DriveStep::Drag(100.0, 200.0, 180.0, 200.0),
                DriveStep::DoubleClick(100.0, 200.0),
            ]
        );
        assert!(
            parse_drive_script("drag 1 2 3")
                .unwrap_err()
                .contains("line 1")
        );
        assert!(
            parse_drive_script("dblclick 1")
                .unwrap_err()
                .contains("line 1")
        );
    }

    #[gpui::test]
    fn keys_enter_presses_the_focused_button(cx: &mut gpui::TestAppContext) {
        use gpui::prelude::*;
        use std::cell::Cell;
        use std::rc::Rc;
        struct Host(gpui::FocusHandle, Rc<Cell<u32>>);
        impl gpui::Render for Host {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let clicks = Rc::clone(&self.1);
                gpui::div()
                    .id("button")
                    .size(px(50.0))
                    .track_focus(&self.0)
                    .on_click(move |_, _, _| clicks.set(clicks.get() + 1))
            }
        }
        let clicks = Rc::new(Cell::new(0));
        let held = Rc::clone(&clicks);
        let (host, cx) = cx.add_window_view(|_, cx| Host(cx.focus_handle(), held));
        cx.update(|window, cx| {
            let focus = host.read(cx).0.clone();
            window.focus(&focus, cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let enter = Keystroke::parse("enter").expect("enter");
        cx.update(|window, cx| press_and_release(window, enter, cx));
        assert_eq!(clicks.get(), 1);
    }
}
