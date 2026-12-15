//! Spike A: GPUI 0.3.0 + Tahoe translucent glass + custom TTF fonts +
//! zero-copy AVFoundation (`AVQueuePlayer` + `AVPlayerLooper` +
//! `AVPlayerItemVideoOutput`) `CVPixelBuffer` rendering via GPUI `surface()` +
//! pause-on-hide occlusion hook.

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, Context, ObjectFit, SharedString, Subscription, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowOptions, WindowVisibility, div, point,
    prelude::*, px, rgb, rgba, size, surface,
};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::NSWorkspace;
use objc2_av_foundation::{
    AVPlayerItem, AVPlayerItemVideoOutput, AVPlayerLooper, AVPlayerLooperStatus, AVQueuePlayer,
};
use objc2_core_foundation::{CFRetained, CFString};
use objc2_core_media::CMTime;
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane,
    CVPixelBufferGetIOSurface, CVPixelBufferGetPixelFormatType, CVPixelBufferGetPlaneCount,
    CVPixelBufferGetWidth, CVPixelBufferGetWidthOfPlane, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelBufferMetalCompatibilityKey, kCVPixelBufferPixelFormatTypeKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};
use objc2_io_surface as _;
use tokio as _;

const BRICOLAGE_TTF: &[u8] = include_bytes!("../fonts/BricolageGrotesque-Variable.ttf");
const DM_MONO_TTF: &[u8] = include_bytes!("../fonts/DMMono-Regular.ttf");

/// Exact closed-form damped harmonic oscillator spring helper.
/// No numerical integration drift; supports underdamped, critically damped,
/// overdamped, and instant `reduce_motion` snapping.
#[derive(Clone, Copy, Debug)]
struct ClosedFormSpring {
    from: f32,
    to: f32,
    initial_velocity: f32,
    stiffness: f32,
    damping: f32,
    mass: f32,
    reduce_motion: bool,
}

impl ClosedFormSpring {
    fn new(from: f32, to: f32, stiffness: f32, damping: f32, reduce_motion: bool) -> Self {
        Self {
            from,
            to,
            initial_velocity: 0.0,
            stiffness: stiffness.max(1e-4),
            damping: damping.max(0.0),
            mass: 1.0,
            reduce_motion,
        }
    }

    /// Returns `(position, velocity)` at `t` seconds since spring start.
    fn sample(&self, t: f32) -> (f32, f32) {
        if self.reduce_motion || t <= 0.0 {
            return if self.reduce_motion {
                (self.to, 0.0)
            } else {
                (self.from, self.initial_velocity)
            };
        }

        let x0 = self.from - self.to;
        let v0 = self.initial_velocity;
        let omega0 = (self.stiffness / self.mass).sqrt();
        let zeta = self.damping / (2.0 * (self.stiffness * self.mass).sqrt());

        let (x, v) = if zeta < 1.0 - 1e-5 {
            // Underdamped
            let omega_d = omega0 * (1.0 - zeta * zeta).sqrt();
            let decay = (-zeta * omega0 * t).exp();
            let a = x0;
            let b = (v0 + zeta * omega0 * x0) / omega_d;
            let (s, c) = (omega_d * t).sin_cos();
            let pos = decay * (a * c + b * s);
            let vel = decay
                * ((-zeta * omega0 * a + omega_d * b) * c + (-zeta * omega0 * b - omega_d * a) * s);
            (pos, vel)
        } else if (zeta - 1.0).abs() <= 1e-5 {
            // Critically damped
            let decay = (-omega0 * t).exp();
            let a = x0;
            let b = v0 + omega0 * x0;
            let pos = decay * (a + b * t);
            let vel = decay * (b - omega0 * (a + b * t));
            (pos, vel)
        } else {
            // Overdamped
            let root = (zeta * zeta - 1.0).sqrt();
            let r1 = -omega0 * (zeta - root);
            let r2 = -omega0 * (zeta + root);
            let c1 = (v0 - r2 * x0) / (r1 - r2);
            let c2 = x0 - c1;
            let e1 = (r1 * t).exp();
            let e2 = (r2 * t).exp();
            let pos = c1 * e1 + c2 * e2;
            let vel = c1 * r1 * e1 + c2 * r2 * e2;
            (pos, vel)
        };

        (self.to + x, v)
    }

    fn is_settled(&self, t: f32) -> bool {
        if self.reduce_motion {
            return true;
        }
        let (pos, vel) = self.sample(t);
        (pos - self.to).abs() < 1e-3 && vel.abs() < 1e-3
    }
}

#[derive(Clone, Debug, Default)]
struct DecodeStats {
    frames_decoded: usize,
    iosurface_backed: usize,
    last_pixel_format: u32,
    last_width: usize,
    last_height: usize,
    last_plane_count: usize,
    last_y_size: (usize, usize),
    last_cbcr_size: (usize, usize),
    min_copy_us: u128,
    max_copy_us: u128,
    total_copy_us: u128,
    unique_pts_count: usize,
    last_pts_secs: f64,
}

impl DecodeStats {
    fn avg_copy_ms(&self) -> f64 {
        if self.frames_decoded == 0 {
            0.0
        } else {
            (self.total_copy_us as f64 / self.frames_decoded as f64) / 1000.0
        }
    }
}

fn format_fourcc(code: u32) -> String {
    let bytes = code.to_be_bytes();
    if bytes.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
        String::from_utf8_lossy(&bytes).into_owned()
    } else {
        format!("0x{code:08x}")
    }
}

#[inline]
unsafe fn cf_string_as_ns_string(s: &CFString) -> &NSString {
    // SAFETY: CFString and NSString are toll-free bridged on macOS.
    unsafe { &*(s as *const CFString as *const NSString) }
}

#[inline]
fn as_any_object<T>(obj: &T) -> &AnyObject {
    // SAFETY: Objective-C class references have identical representation to AnyObject.
    unsafe { &*(obj as *const T as *const AnyObject) }
}

fn build_nv12_pixel_buffer_attributes() -> Retained<NSDictionary<NSString, AnyObject>> {
    let fmt_key = unsafe { cf_string_as_ns_string(kCVPixelBufferPixelFormatTypeKey) };
    let metal_key = unsafe { cf_string_as_ns_string(kCVPixelBufferMetalCompatibilityKey) };
    let iosurface_key = unsafe { cf_string_as_ns_string(kCVPixelBufferIOSurfacePropertiesKey) };

    // GPUI 0.3.0 MetalRenderer::draw_surfaces strictly requires
    // kCVPixelFormatType_420YpCbCr8BiPlanarFullRange ('420f' / 0x34323066).
    let fmt_val = NSNumber::numberWithUnsignedInt(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange);
    let metal_val = NSNumber::numberWithBool(true);
    let empty_iosurface_props: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::new();

    NSDictionary::from_slices(
        &[fmt_key, metal_key, iosurface_key],
        &[
            as_any_object(&*fmt_val),
            as_any_object(&*metal_val),
            as_any_object(&*empty_iosurface_props),
        ],
    )
}

/// Hardware-accelerated zero-copy looping video player backed by
/// `AVQueuePlayer` + `AVPlayerLooper` + per-replica `AVPlayerItemVideoOutput`.
struct AvVideoLoopPlayer {
    player: Retained<AVQueuePlayer>,
    looper: Retained<AVPlayerLooper>,
    pixel_buffer_attrs: Retained<NSDictionary<NSString, AnyObject>>,
    /// Maps each replica `AVPlayerItem` pointer address to its attached video output.
    /// Important AVFoundation gotcha: `AVPlayerLooper` does NOT copy
    /// `AVPlayerItemOutput` attachments from the template item to its replicas.
    attached_outputs: Vec<(
        usize,
        Retained<AVPlayerItem>,
        Retained<AVPlayerItemVideoOutput>,
    )>,
    current_frame: Option<CFRetained<CVPixelBuffer>>,
    stats: DecodeStats,
    seen_pts_millis: HashSet<i64>,
    paused_for_occlusion: bool,
}

impl AvVideoLoopPlayer {
    fn new(video_path: &Path, mtm: MainThreadMarker) -> Result<Self, String> {
        let path_str = video_path
            .to_str()
            .ok_or_else(|| "video path is not valid UTF-8".to_string())?;
        let ns_path = NSString::from_str(path_str);
        let url = NSURL::fileURLWithPath(&ns_path);
        let pixel_buffer_attrs = build_nv12_pixel_buffer_attributes();

        let (player, looper) = unsafe {
            let template_item = AVPlayerItem::playerItemWithURL(&url, mtm);
            let player = AVQueuePlayer::new(mtm);
            player.setMuted(true);
            player.setAutomaticallyWaitsToMinimizeStalling(false);
            let looper =
                AVPlayerLooper::playerLooperWithPlayer_templateItem(&player, &template_item);
            (player, looper)
        };

        let mut this = Self {
            player,
            looper,
            pixel_buffer_attrs,
            attached_outputs: Vec::new(),
            current_frame: None,
            stats: DecodeStats {
                min_copy_us: u128::MAX,
                ..Default::default()
            },
            seen_pts_millis: HashSet::new(),
            paused_for_occlusion: false,
        };

        this.attach_outputs_to_replicas(mtm);
        this.resume();
        Ok(this)
    }

    fn attach_output_for_item(&mut self, item: &AVPlayerItem) -> usize {
        let addr = item as *const AVPlayerItem as usize;
        if let Some(idx) = self
            .attached_outputs
            .iter()
            .position(|(a, _, _)| *a == addr)
        {
            return idx;
        }
        let output = unsafe {
            let output = AVPlayerItemVideoOutput::initWithPixelBufferAttributes(
                AVPlayerItemVideoOutput::alloc(),
                Some(&self.pixel_buffer_attrs),
            );
            output.setSuppressesPlayerRendering(true);
            item.addOutput(&output);
            output
        };
        let retained_item =
            unsafe { Retained::retain(item as *const AVPlayerItem as *mut AVPlayerItem) }
                .expect("AVPlayerItem retain failed");
        self.attached_outputs.push((addr, retained_item, output));
        self.attached_outputs.len() - 1
    }

    fn attach_outputs_to_replicas(&mut self, mtm: MainThreadMarker) {
        let replicas = unsafe { self.looper.loopingPlayerItems(mtm) };
        for replica in replicas.iter() {
            self.attach_output_for_item(&replica);
        }
        if let Some(current) = unsafe { self.player.currentItem() } {
            self.attach_output_for_item(&current);
        }
    }

    fn resume(&mut self) {
        self.paused_for_occlusion = false;
        unsafe {
            self.player.play();
        }
    }

    fn pause(&mut self) {
        self.paused_for_occlusion = true;
        unsafe {
            self.player.pause();
        }
    }

    fn set_visible(&mut self, visible: bool) {
        if visible {
            if self.paused_for_occlusion {
                self.resume();
            }
        } else if !self.paused_for_occlusion {
            self.pause();
        }
    }

    fn rate(&self) -> f32 {
        unsafe { self.player.rate() }
    }

    fn loop_count(&self) -> isize {
        unsafe { self.looper.loopCount() }
    }

    fn looper_status(&self) -> AVPlayerLooperStatus {
        unsafe { self.looper.status() }
    }

    fn poll_frame(&mut self, mtm: MainThreadMarker) -> bool {
        if self.paused_for_occlusion {
            return false;
        }
        self.attach_outputs_to_replicas(mtm);

        let Some(current_item) = (unsafe { self.player.currentItem() }) else {
            return false;
        };
        let output_idx = self.attach_output_for_item(&current_item);
        let item_time = unsafe { current_item.currentTime() };
        let output = &self.attached_outputs[output_idx].2;

        let has_new = unsafe { output.hasNewPixelBufferForItemTime(item_time) };
        if !has_new {
            return false;
        }

        let mut display_time = CMTime {
            value: 0,
            timescale: 1,
            flags: objc2_core_media::CMTimeFlags(0),
            epoch: 0,
        };
        let t0 = Instant::now();
        let maybe_buf = unsafe {
            output.copyPixelBufferForItemTime_itemTimeForDisplay(item_time, &mut display_time)
        };
        let copy_us = t0.elapsed().as_micros();

        let Some(retained_buf) = maybe_buf else {
            return false;
        };

        // Zero-copy ownership transfer from objc2::rc::Retained<CVPixelBuffer>
        // to objc2_core_foundation::CFRetained<CVPixelBuffer> expected by GPUI.
        let cf_buf: CFRetained<CVPixelBuffer> = CFRetained::from(retained_buf);

        let pixel_format = CVPixelBufferGetPixelFormatType(&cf_buf);
        let width = CVPixelBufferGetWidth(&cf_buf);
        let height = CVPixelBufferGetHeight(&cf_buf);
        let plane_count = CVPixelBufferGetPlaneCount(&cf_buf);
        let y_size = (
            CVPixelBufferGetWidthOfPlane(&cf_buf, 0),
            CVPixelBufferGetHeightOfPlane(&cf_buf, 0),
        );
        let cbcr_size = if plane_count >= 2 {
            (
                CVPixelBufferGetWidthOfPlane(&cf_buf, 1),
                CVPixelBufferGetHeightOfPlane(&cf_buf, 1),
            )
        } else {
            (0, 0)
        };
        let has_iosurface = CVPixelBufferGetIOSurface(Some(&cf_buf)).is_some();

        self.stats.frames_decoded += 1;
        if has_iosurface {
            self.stats.iosurface_backed += 1;
        }
        self.stats.last_pixel_format = pixel_format;
        self.stats.last_width = width;
        self.stats.last_height = height;
        self.stats.last_plane_count = plane_count;
        self.stats.last_y_size = y_size;
        self.stats.last_cbcr_size = cbcr_size;
        self.stats.min_copy_us = self.stats.min_copy_us.min(copy_us);
        self.stats.max_copy_us = self.stats.max_copy_us.max(copy_us);
        self.stats.total_copy_us += copy_us;

        if display_time.timescale > 0 {
            let pts_secs = display_time.value as f64 / display_time.timescale as f64;
            self.stats.last_pts_secs = pts_secs;
            self.seen_pts_millis
                .insert((pts_secs * 1000.0).round() as i64);
            self.stats.unique_pts_count = self.seen_pts_millis.len();
        }

        self.current_frame = Some(cf_buf);
        true
    }
}

impl Drop for AvVideoLoopPlayer {
    fn drop(&mut self) {
        unsafe {
            self.player.pause();
            self.looper.disableLooping();
        }
    }
}

struct SpikeConfig {
    video_path: PathBuf,
    auto_frames: Option<usize>,
    timeout_secs: u64,
    show_window: bool,
}

fn parse_args() -> SpikeConfig {
    let mut video_path = PathBuf::from("/tmp/kino-spike-a-loop.mp4");
    let mut auto_frames = Some(35usize);
    let mut timeout_secs = 8u64;
    let mut show_window = true;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--video" => {
                if let Some(p) = args.next() {
                    video_path = PathBuf::from(p);
                }
            }
            "--auto-frames" => {
                if let Some(n) = args.next() {
                    auto_frames = n.parse::<usize>().ok();
                }
            }
            "--interactive" => {
                auto_frames = None;
            }
            "--timeout" => {
                if let Some(s) = args.next()
                    && let Ok(v) = s.parse::<u64>()
                {
                    timeout_secs = v;
                }
            }
            "--hidden" => {
                show_window = false;
            }
            _ => {}
        }
    }

    SpikeConfig {
        video_path,
        auto_frames,
        timeout_secs,
        show_window,
    }
}

struct SpikeVideoView {
    player: AvVideoLoopPlayer,
    started_at: Instant,
    spring: ClosedFormSpring,
    display_font: SharedString,
    mono_font: SharedString,
    render_count: usize,
    surface_paint_count: usize,
    visibility_events: usize,
    last_visibility: WindowVisibility,
    auto_frames: Option<usize>,
    finished: bool,
    _subscriptions: Vec<Subscription>,
}

impl SpikeVideoView {
    fn new(
        config: &SpikeConfig,
        display_font: SharedString,
        mono_font: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Self, String> {
        let mtm = MainThreadMarker::new().ok_or("must initialize AVPlayer on macOS main thread")?;
        let player = AvVideoLoopPlayer::new(&config.video_path, mtm)?;
        let initial_vis = window.visibility();

        let entity = cx.entity().downgrade();
        let auto_mode = config.auto_frames.is_some();
        let vis_sub = window.observe_window_visibility(move |visibility, _window, cx| {
            if let Some(view) = entity.upgrade() {
                view.update(cx, |this, cx| {
                    this.visibility_events += 1;
                    this.last_visibility = visibility;
                    // In interactive mode, immediately pause AVPlayer when occluded/hidden.
                    // In automated verification mode, we keep decoding until target frames
                    // are collected even if another window covers the non-activating test window,
                    // then explicitly verify pause-on-hide right before exiting.
                    if !auto_mode {
                        this.player.set_visible(visibility.is_visible());
                    }
                    cx.notify();
                });
            }
        });

        let timeout_secs = config.timeout_secs;
        let auto_frames = config.auto_frames;
        cx.spawn(async move |this, cx| {
            let start = Instant::now();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(12))
                    .await;

                let should_stop = this
                    .update(cx, |view, cx| {
                        let Some(mtm) = MainThreadMarker::new() else {
                            return true;
                        };
                        if view.player.poll_frame(mtm) {
                            cx.notify();
                        }
                        if let Some(target) = auto_frames {
                            let reached = view.player.stats.frames_decoded >= target;
                            let timed_out = start.elapsed() >= Duration::from_secs(timeout_secs);
                            if (reached || timed_out) && !view.finished {
                                view.finish_automated_run(cx);
                                return true;
                            }
                        }
                        false
                    })
                    .unwrap_or(true);

                if should_stop {
                    break;
                }
            }
        })
        .detach();

        let reduce_motion = NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();

        Ok(Self {
            player,
            started_at: Instant::now(),
            spring: ClosedFormSpring::new(0.0, 1.0, 260.0, 22.0, reduce_motion),
            display_font,
            mono_font,
            render_count: 0,
            surface_paint_count: 0,
            visibility_events: 0,
            last_visibility: initial_vis,
            auto_frames,
            finished: false,
            _subscriptions: vec![vis_sub],
        })
    }

    fn finish_automated_run(&mut self, cx: &mut Context<Self>) {
        self.finished = true;
        let rate_before_pause = self.player.rate();
        self.player.set_visible(false);
        let rate_after_pause = self.player.rate();

        let s = &self.player.stats;
        let min_ms = if s.frames_decoded > 0 {
            s.min_copy_us as f64 / 1000.0
        } else {
            0.0
        };
        let max_ms = s.max_copy_us as f64 / 1000.0;

        println!("=== SPIKE A VERIFICATION REPORT ===");
        println!("display_font={}", self.display_font);
        println!("mono_font={}", self.mono_font);
        println!("looper_status={:?}", self.player.looper_status());
        println!("loop_count={}", self.player.loop_count());
        println!(
            "replica_outputs_attached={}",
            self.player.attached_outputs.len()
        );
        println!("frames_decoded={}", s.frames_decoded);
        println!("unique_pts_count={}", s.unique_pts_count);
        println!(
            "iosurface_backed={}/{}",
            s.iosurface_backed, s.frames_decoded
        );
        println!(
            "pixel_format={} (0x{:08x})",
            format_fourcc(s.last_pixel_format),
            s.last_pixel_format
        );
        println!("dimensions={}x{}", s.last_width, s.last_height);
        println!(
            "planes={} y={}x{} cbcr={}x{}",
            s.last_plane_count,
            s.last_y_size.0,
            s.last_y_size.1,
            s.last_cbcr_size.0,
            s.last_cbcr_size.1
        );
        println!(
            "copy_time_ms min={:.4} avg={:.4} max={:.4}",
            min_ms,
            s.avg_copy_ms(),
            max_ms
        );
        println!(
            "gpui_renders={} surface_paints={}",
            self.render_count, self.surface_paint_count
        );
        println!(
            "visibility_hook_events={} initial_or_last_vis={:?}",
            self.visibility_events, self.last_visibility
        );
        println!(
            "pause_on_hide rate_before={:.2} rate_after={:.2} paused_flag={}",
            rate_before_pause, rate_after_pause, self.player.paused_for_occlusion
        );
        println!("elapsed_ms={}", self.started_at.elapsed().as_millis());
        println!("=== END REPORT ===");

        cx.quit();
    }
}

impl Render for SpikeVideoView {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.render_count += 1;
        let elapsed = self.started_at.elapsed().as_secs_f32();
        let (spring_t, _) = self.spring.sample(elapsed);

        if !self.spring.is_settled(elapsed) || self.player.rate() > 0.0 {
            window.request_animation_frame();
        }

        let video_layer = if let Some(frame) = self.player.current_frame.clone() {
            self.surface_paint_count += 1;
            div()
                .size_full()
                .child(surface(frame).object_fit(ObjectFit::Cover).size_full())
        } else {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x0a0a0acc))
                .text_color(rgb(0x888888))
                .child("Waiting for first NV12 CVPixelBuffer...")
        };

        let card_opacity = spring_t.clamp(0.0, 1.0);
        let stats = &self.player.stats;
        let metrics_line = format!(
            "{} frames | {} | {}x{} | IOSurface {}/{} | {:.3} ms avg",
            stats.frames_decoded,
            format_fourcc(stats.last_pixel_format),
            stats.last_width,
            stats.last_height,
            stats.iosurface_backed,
            stats.frames_decoded,
            stats.avg_copy_ms(),
        );

        let mode_label = if self.auto_frames.is_some() {
            "Automated Smoke"
        } else {
            "Interactive"
        };

        // Tahoe translucent glass overlay card over live zero-copy video surface.
        let glass_card = div()
            .absolute()
            .bottom(px(20.0))
            .left(px(20.0))
            .right(px(20.0))
            .px(px(18.0))
            .py(px(14.0))
            .rounded(px(14.0))
            .bg(rgba(0x141414b8))
            .border_1()
            .border_color(rgba(0xffffff28))
            .opacity(card_opacity)
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_family(self.display_font.clone())
                            .text_size(px(18.0))
                            .text_color(rgb(0xf5f5f5))
                            .child("Kino Spike A: Zero-Copy AVFoundation Surface"),
                    )
                    .child(
                        div()
                            .px(px(10.0))
                            .py(px(3.0))
                            .rounded(px(999.0))
                            .bg(rgb(0xf7d417))
                            .text_color(rgb(0x121212))
                            .font_family(self.mono_font.clone())
                            .text_size(px(11.0))
                            .child(mode_label),
                    ),
            )
            .child(
                div()
                    .font_family(self.mono_font.clone())
                    .text_size(px(12.0))
                    .text_color(rgb(0xd4d4d8))
                    .child(metrics_line),
            );

        div()
            .relative()
            .size_full()
            .bg(rgba(0x0a0a0ab0))
            .child(video_layer)
            .child(glass_card)
    }
}

fn register_custom_fonts(cx: &App) -> (SharedString, SharedString) {
    let before: HashSet<String> = cx.text_system().all_font_names().into_iter().collect();
    cx.text_system()
        .add_fonts(vec![
            Cow::Borrowed(BRICOLAGE_TTF),
            Cow::Borrowed(DM_MONO_TTF),
        ])
        .expect("failed to register bundled TTF fonts");

    let after = cx.text_system().all_font_names();
    let added: Vec<String> = after
        .iter()
        .filter(|name| !before.contains(*name))
        .cloned()
        .collect();
    println!("registered_custom_font_families={added:?}");

    let display_font = after
        .iter()
        .find(|n| n.contains("Bricolage"))
        .cloned()
        .unwrap_or_else(|| "Bricolage Grotesque".to_string());
    let mono_font = after
        .iter()
        .find(|n| n.contains("DM Mono"))
        .cloned()
        .unwrap_or_else(|| "DM Mono".to_string());

    (
        SharedString::from(display_font),
        SharedString::from(mono_font),
    )
}

fn main() {
    let config = parse_args();
    if !config.video_path.exists() {
        eprintln!(
            "missing test video at {} (pass --video <path>)",
            config.video_path.display()
        );
        std::process::exit(1);
    }

    gpui_platform::application().run(move |cx: &mut App| {
        let (display_font, mono_font) = register_custom_fonts(cx);

        let bounds = Bounds {
            origin: point(px(40.0), px(40.0)),
            size: size(px(640.0), px(360.0)),
        };

        let is_interactive = config.auto_frames.is_none();
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Kino Spike A".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(14.0), px(14.0))),
                }),
                window_background: WindowBackgroundAppearance::Blurred,
                focus: is_interactive,
                show: config.show_window,
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| {
                    SpikeVideoView::new(&config, display_font, mono_font, window, cx)
                        .expect("failed to initialize AvVideoLoopPlayer")
                })
            },
        )
        .detach_and_log_err(cx);

        if is_interactive {
            cx.activate(true);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::ClosedFormSpring;

    #[test]
    fn spring_converges_for_all_damping_regimes() {
        let underdamped = ClosedFormSpring::new(0.0, 1.0, 260.0, 20.0, false);
        let critical = ClosedFormSpring::new(0.0, 1.0, 100.0, 20.0, false);
        let overdamped = ClosedFormSpring::new(0.0, 1.0, 100.0, 30.0, false);

        for spring in [underdamped, critical, overdamped] {
            let (start, _) = spring.sample(0.0);
            assert!((start - 0.0).abs() < 1e-5);
            let (end, _) = spring.sample(2.0);
            assert!((end - 1.0).abs() < 1e-2, "expected convergence, got {end}");
            assert!(spring.is_settled(3.0));
        }
    }

    #[test]
    fn spring_respects_reduce_motion() {
        let spring = ClosedFormSpring::new(0.0, 1.0, 260.0, 20.0, true);
        let (pos, vel) = spring.sample(0.0);
        assert_eq!(pos, 1.0);
        assert_eq!(vel, 0.0);
        assert!(spring.is_settled(0.0));
    }
}
