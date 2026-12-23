//! Zero-copy hardware video surface players (`AmbientLoopPlayer` and `ClipVideoPlayer`) backed by
//! AVFoundation (`AVQueuePlayer` + `AVPlayerLooper` and seekable `AVPlayer`) outputting full-range
//! NV12 (`420f`) `IOSurface`-backed `CVPixelBuffer` frames directly into GPUI's `surface()`.

use gpui::{Entity, ObjectFit, Subscription, Window};

/// Formats a 32-bit CoreVideo FourCC pixel format code into printable ASCII or hex.
pub fn format_fourcc(code: u32) -> String {
    let bytes = code.to_be_bytes();
    if bytes.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
        String::from_utf8_lossy(&bytes).into_owned()
    } else {
        format!("0x{code:08x}")
    }
}

/// Telemetry collected from zero-copy video surface polling.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DecodeStats {
    pub frames_decoded: usize,
    pub iosurface_backed: usize,
    pub last_pixel_format: u32,
    pub last_width: usize,
    pub last_height: usize,
    pub last_plane_count: usize,
    pub last_y_size: (usize, usize),
    pub last_cbcr_size: (usize, usize),
    pub min_copy_us: u128,
    pub max_copy_us: u128,
    pub total_copy_us: u128,
    pub unique_pts_count: usize,
    pub last_pts_secs: f64,
}

impl DecodeStats {
    pub fn new() -> Self {
        Self {
            min_copy_us: u128::MAX,
            ..Default::default()
        }
    }

    pub fn avg_copy_ms(&self) -> f64 {
        if self.frames_decoded == 0 {
            0.0
        } else {
            (self.total_copy_us as f64 / self.frames_decoded as f64) / 1000.0
        }
    }

    pub fn min_copy_ms(&self) -> f64 {
        if self.frames_decoded == 0 || self.min_copy_us == u128::MAX {
            0.0
        } else {
            self.min_copy_us as f64 / 1000.0
        }
    }
}

/// Cross-platform handle to a decoded hardware video surface frame.
///
/// On macOS this holds a zero-copy retained `CVPixelBuffer` ready to pass directly into
/// `gpui::surface(...)`. On other platforms this is an uninhabited-data placeholder.
#[derive(Clone)]
pub struct SurfaceFrame {
    #[cfg(target_os = "macos")]
    buffer: objc2_core_foundation::CFRetained<objc2_core_video::CVPixelBuffer>,
    #[cfg(not(target_os = "macos"))]
    _private: (),
}

impl SurfaceFrame {
    #[cfg(target_os = "macos")]
    pub fn from_pixel_buffer(
        buffer: objc2_core_foundation::CFRetained<objc2_core_video::CVPixelBuffer>,
    ) -> Self {
        Self { buffer }
    }

    #[cfg(target_os = "macos")]
    pub fn pixel_buffer(
        &self,
    ) -> &objc2_core_foundation::CFRetained<objc2_core_video::CVPixelBuffer> {
        &self.buffer
    }

    #[cfg(target_os = "macos")]
    pub fn into_pixel_buffer(
        self,
    ) -> objc2_core_foundation::CFRetained<objc2_core_video::CVPixelBuffer> {
        self.buffer
    }

    /// Wraps the frame in a GPUI `Surface` element configured with `object_fit`.
    #[cfg(target_os = "macos")]
    pub fn into_surface_element(self, object_fit: ObjectFit) -> gpui::Surface {
        gpui::surface(self.buffer).object_fit(object_fit)
    }
}

/// Cross-platform trait implemented by hardware video surface players.
pub trait VideoSurfaceProvider {
    fn play(&mut self);
    fn pause(&mut self);
    fn set_visible(&mut self, visible: bool);
    fn is_paused_for_occlusion(&self) -> bool;
    fn rate(&self) -> f32;
    fn poll_frame(&mut self) -> bool;
    fn current_frame(&self) -> Option<SurfaceFrame>;
    fn stats(&self) -> &DecodeStats;
}

/// Binds a GPUI `Window::observe_window_visibility` hook to a view entity that owns a video player
/// (or invokes a callback with `visibility.is_visible()`).
pub fn observe_window_visibility_for_video<V: 'static>(
    window: &mut Window,
    entity: Entity<V>,
    mut on_visibility: impl FnMut(&mut V, bool, &mut gpui::Context<V>) + 'static,
) -> Subscription {
    let weak = entity.downgrade();
    window.observe_window_visibility(move |visibility, _window, cx| {
        if let Some(view) = weak.upgrade() {
            let visible = visibility.is_visible();
            view.update(cx, |this, cx| {
                on_visibility(this, visible, cx);
                cx.notify();
            });
        }
    })
}

#[cfg(target_os = "macos")]
mod macos {
    use super::{DecodeStats, SurfaceFrame, VideoSurfaceProvider};
    use crate::PlatformError;

    use std::collections::HashSet;
    use std::path::Path;
    use std::ptr::NonNull;
    use std::time::Instant;

    use gpui::ObjectFit;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_av_foundation::{
        AVPlayer, AVPlayerItem, AVPlayerItemVideoOutput, AVPlayerLooper, AVPlayerLooperStatus,
        AVQueuePlayer,
    };
    use objc2_core_foundation::{CFDictionary, CFRetained, CFString};
    use objc2_core_media::{CMTime, CMTimeFlags};
    use objc2_core_video::{
        CVPixelBuffer, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane,
        CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane, CVPixelBufferGetIOSurface,
        CVPixelBufferGetPixelFormatType, CVPixelBufferGetPlaneCount, CVPixelBufferGetWidth,
        CVPixelBufferGetWidthOfPlane, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
        CVPixelBufferPool, CVPixelBufferUnlockBaseAddress, kCVPixelBufferHeightKey,
        kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferMetalCompatibilityKey,
        kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferPoolAllocationThresholdKey,
        kCVPixelBufferWidthKey, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    };
    use objc2_foundation::{NSDictionary, NSMutableDictionary, NSNumber, NSString, NSURL};
    use objc2_io_surface as _;

    #[inline]
    unsafe fn cf_string_as_ns_string(s: &CFString) -> &NSString {
        // SAFETY: CFString and NSString are toll-free bridged on macOS.
        unsafe { &*(s as *const CFString as *const NSString) }
    }

    #[inline]
    fn as_any_object<T>(obj: &T) -> &AnyObject {
        // SAFETY: Objective-C object references share the exact layout of AnyObject.
        unsafe { &*(obj as *const T as *const AnyObject) }
    }

    #[inline]
    fn as_cf<K, V>(dictionary: &NSDictionary<K, V>) -> &CFDictionary {
        // SAFETY: NSDictionary and CFDictionary are toll-free bridged on macOS.
        unsafe { &*(dictionary as *const NSDictionary<K, V> as *const CFDictionary) }
    }

    /// Builds `AVPlayerItemVideoOutput` pixel buffer attributes targeting GPUI 0.3.0's zero-copy
    /// Metal surface format: `420f` (full-range bi-planar NV12) backed by `IOSurface`.
    pub(super) fn build_nv12_pixel_buffer_attributes() -> Retained<NSDictionary<NSString, AnyObject>>
    {
        let fmt_key = unsafe { cf_string_as_ns_string(kCVPixelBufferPixelFormatTypeKey) };
        let metal_key = unsafe { cf_string_as_ns_string(kCVPixelBufferMetalCompatibilityKey) };
        let iosurface_key = unsafe { cf_string_as_ns_string(kCVPixelBufferIOSurfacePropertiesKey) };

        let fmt_val =
            NSNumber::numberWithUnsignedInt(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange);
        let metal_val = NSNumber::numberWithBool(true);
        let empty_iosurface_props: Retained<NSDictionary<NSString, AnyObject>> =
            NSDictionary::new();

        NSDictionary::from_slices(
            &[fmt_key, metal_key, iosurface_key],
            &[
                as_any_object(&*fmt_val),
                as_any_object(&*metal_val),
                as_any_object(&*empty_iosurface_props),
            ],
        )
    }

    /// Reused `420f` buffers of one size, for pictures that come as plain bytes. At most
    /// [`SurfacePool::MOST`] exist at once, so a slow screen cannot make memory grow.
    pub(crate) struct SurfacePool {
        pool: CFRetained<CVPixelBufferPool>,
        limit: Retained<NSDictionary<NSString, NSNumber>>,
        size: (usize, usize),
    }

    impl SurfacePool {
        /// Enough for the picture on screen, the next one and those the GPU is still reading.
        pub(crate) const MOST: usize = 6;

        pub(crate) fn new(width: usize, height: usize) -> Option<Self> {
            let attributes = NSMutableDictionary::dictionaryWithDictionary(
                &build_nv12_pixel_buffer_attributes(),
            );
            // SAFETY: CoreVideo's constant key strings.
            let (width_key, height_key, limit_key) = unsafe {
                (
                    cf_string_as_ns_string(kCVPixelBufferWidthKey),
                    cf_string_as_ns_string(kCVPixelBufferHeightKey),
                    cf_string_as_ns_string(kCVPixelBufferPoolAllocationThresholdKey),
                )
            };
            attributes.insert(width_key, as_any_object(&*NSNumber::new_usize(width)));
            attributes.insert(height_key, as_any_object(&*NSNumber::new_usize(height)));
            let mut pool = std::ptr::null_mut();
            // SAFETY: NSDictionary and CFDictionary are the same object type, and `pool` is
            // writable.
            let pool = unsafe {
                CVPixelBufferPool::create(
                    None,
                    None,
                    Some(as_cf(&attributes)),
                    NonNull::from(&mut pool),
                );
                CFRetained::from_raw(NonNull::new(pool)?)
            };
            let most = NSNumber::new_usize(Self::MOST);
            Some(Self {
                pool,
                limit: NSDictionary::from_slices(&[limit_key], &[&*most]),
                size: (width, height),
            })
        }

        pub(crate) fn size(&self) -> (usize, usize) {
            self.size
        }

        /// Copies one picture of this pool's size: `height` packed rows of brightness, then half
        /// as many rows of color. `None` when every buffer is still in use.
        ///
        /// # Safety
        /// `from` must be readable for `width * height * 3 / 2` bytes. Another program may write
        /// them meanwhile; the caller then throws the copy away.
        pub(crate) unsafe fn copy_nv12(&self, mut from: *const u8) -> Option<SurfaceFrame> {
            let (width, height) = self.size;
            let mut buffer = std::ptr::null_mut();
            // SAFETY: the pool and the limit live through the call, and `buffer` is writable. The
            // rows written are inside each plane, which has this size and stays locked.
            unsafe {
                CVPixelBufferPool::create_pixel_buffer_with_aux_attributes(
                    None,
                    &self.pool,
                    Some(as_cf(&self.limit)),
                    NonNull::from(&mut buffer),
                );
                let buffer = CFRetained::from_raw(NonNull::new(buffer)?);
                if CVPixelBufferLockBaseAddress(&buffer, CVPixelBufferLockFlags(0)) != 0 {
                    return None;
                }
                for (plane, rows) in [(0, height), (1, height / 2)] {
                    let to = CVPixelBufferGetBaseAddressOfPlane(&buffer, plane) as *mut u8;
                    let stride = CVPixelBufferGetBytesPerRowOfPlane(&buffer, plane);
                    for row in 0..rows {
                        std::ptr::copy_nonoverlapping(from, to.add(row * stride), width);
                        from = from.add(width);
                    }
                }
                CVPixelBufferUnlockBaseAddress(&buffer, CVPixelBufferLockFlags(0));
                Some(SurfaceFrame::from_pixel_buffer(buffer))
            }
        }
    }

    fn cmtime_from_seconds(seconds: f64) -> CMTime {
        let clamped = if seconds.is_finite() {
            seconds.max(0.0)
        } else {
            0.0
        };
        const TIMESCALE: i32 = 600;
        CMTime {
            value: (clamped * f64::from(TIMESCALE)).round() as i64,
            timescale: TIMESCALE,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        }
    }

    fn cmtime_zero() -> CMTime {
        CMTime {
            value: 0,
            timescale: 600,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        }
    }

    fn cmtime_to_seconds(time: CMTime) -> Option<f64> {
        if !time.flags.contains(CMTimeFlags::Valid) || time.timescale <= 0 {
            return None;
        }
        if time.flags.contains(CMTimeFlags::Indefinite)
            || time.flags.contains(CMTimeFlags::PositiveInfinity)
            || time.flags.contains(CMTimeFlags::NegativeInfinity)
        {
            return None;
        }
        Some(time.value as f64 / f64::from(time.timescale))
    }

    fn file_url_for_path(video_path: &Path) -> Result<Retained<NSURL>, PlatformError> {
        if !video_path.exists() {
            return Err(PlatformError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("video file not found: {}", video_path.display()),
            )));
        }
        let path_str = video_path
            .to_str()
            .ok_or_else(|| PlatformError::Platform("video path is not valid UTF-8".into()))?;
        let ns_path = NSString::from_str(path_str);
        Ok(NSURL::fileURLWithPath(&ns_path))
    }

    fn record_pixel_buffer_stats(
        stats: &mut DecodeStats,
        seen_pts_millis: &mut HashSet<i64>,
        cf_buf: &CFRetained<CVPixelBuffer>,
        display_time: CMTime,
        copy_us: u128,
    ) {
        let pixel_format = CVPixelBufferGetPixelFormatType(cf_buf);
        let width = CVPixelBufferGetWidth(cf_buf);
        let height = CVPixelBufferGetHeight(cf_buf);
        let plane_count = CVPixelBufferGetPlaneCount(cf_buf);
        let y_size = (
            CVPixelBufferGetWidthOfPlane(cf_buf, 0),
            CVPixelBufferGetHeightOfPlane(cf_buf, 0),
        );
        let cbcr_size = if plane_count >= 2 {
            (
                CVPixelBufferGetWidthOfPlane(cf_buf, 1),
                CVPixelBufferGetHeightOfPlane(cf_buf, 1),
            )
        } else {
            (0, 0)
        };
        let has_iosurface = CVPixelBufferGetIOSurface(Some(cf_buf)).is_some();

        stats.frames_decoded += 1;
        if has_iosurface {
            stats.iosurface_backed += 1;
        }
        stats.last_pixel_format = pixel_format;
        stats.last_width = width;
        stats.last_height = height;
        stats.last_plane_count = plane_count;
        stats.last_y_size = y_size;
        stats.last_cbcr_size = cbcr_size;
        stats.min_copy_us = stats.min_copy_us.min(copy_us);
        stats.max_copy_us = stats.max_copy_us.max(copy_us);
        stats.total_copy_us += copy_us;

        if let Some(pts_secs) = cmtime_to_seconds(display_time) {
            stats.last_pts_secs = pts_secs;
            seen_pts_millis.insert((pts_secs * 1000.0).round() as i64);
            stats.unique_pts_count = seen_pts_millis.len();
        }
    }

    fn poll_output_frame(
        output: &AVPlayerItemVideoOutput,
        item_time: CMTime,
        stats: &mut DecodeStats,
        seen_pts_millis: &mut HashSet<i64>,
    ) -> Option<CFRetained<CVPixelBuffer>> {
        let has_new = unsafe { output.hasNewPixelBufferForItemTime(item_time) };
        if !has_new {
            return None;
        }
        let mut display_time = CMTime {
            value: 0,
            timescale: 1,
            flags: CMTimeFlags(0),
            epoch: 0,
        };
        let t0 = Instant::now();
        let maybe_buf = unsafe {
            output.copyPixelBufferForItemTime_itemTimeForDisplay(item_time, &mut display_time)
        };
        let copy_us = t0.elapsed().as_micros();
        let retained_buf = maybe_buf?;
        let cf_buf = CFRetained::from(retained_buf);
        record_pixel_buffer_stats(stats, seen_pts_millis, &cf_buf, display_time, copy_us);
        Some(cf_buf)
    }

    /// Seamless muted ambient loop player backed by `AVQueuePlayer` + `AVPlayerLooper` +
    /// per-replica `AVPlayerItemVideoOutput`.
    ///
    /// Designed for Stage Theme `loop.mp4` playback directly into GPUI's `surface()` with instant
    /// pause-on-hide occlusion handling and clean `Drop` release.
    pub struct AmbientLoopPlayer {
        mtm: MainThreadMarker,
        player: Retained<AVQueuePlayer>,
        looper: Retained<AVPlayerLooper>,
        pixel_buffer_attrs: Retained<NSDictionary<NSString, AnyObject>>,
        /// Maps each active replica `AVPlayerItem` pointer address to its attached video output.
        /// `AVPlayerLooper` does not clone `AVPlayerItemOutput` attachments onto replicas.
        attached_outputs: Vec<(
            usize,
            Retained<AVPlayerItem>,
            Retained<AVPlayerItemVideoOutput>,
        )>,
        current_frame: Option<CFRetained<CVPixelBuffer>>,
        stats: DecodeStats,
        seen_pts_millis: HashSet<i64>,
        paused_for_occlusion: bool,
        user_paused: bool,
    }

    impl AmbientLoopPlayer {
        pub fn new(video_path: &Path, mtm: MainThreadMarker) -> Result<Self, PlatformError> {
            let url = file_url_for_path(video_path)?;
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
                mtm,
                player,
                looper,
                pixel_buffer_attrs,
                attached_outputs: Vec::new(),
                current_frame: None,
                stats: DecodeStats::new(),
                seen_pts_millis: HashSet::new(),
                paused_for_occlusion: false,
                user_paused: false,
            };

            this.sync_replica_outputs();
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

        fn sync_replica_outputs(&mut self) {
            let replicas = unsafe { self.looper.loopingPlayerItems(self.mtm) };
            let mut active_addrs = HashSet::with_capacity(replicas.len() + 1);
            for replica in replicas.iter() {
                active_addrs.insert(&*replica as *const AVPlayerItem as usize);
                self.attach_output_for_item(&replica);
            }
            if let Some(current) = unsafe { self.player.currentItem() } {
                active_addrs.insert(&*current as *const AVPlayerItem as usize);
                self.attach_output_for_item(&current);
            }

            // Detach and release stale replica outputs so long sessions never leak outputs.
            let mut idx = 0;
            while idx < self.attached_outputs.len() {
                if !active_addrs.contains(&self.attached_outputs[idx].0) {
                    let (_, item, output) = self.attached_outputs.swap_remove(idx);
                    unsafe {
                        item.removeOutput(&output);
                    }
                } else {
                    idx += 1;
                }
            }
        }

        pub fn resume(&mut self) {
            self.user_paused = false;
            self.paused_for_occlusion = false;
            unsafe {
                self.player.play();
            }
        }

        pub fn pause_playback(&mut self) {
            self.user_paused = true;
            unsafe {
                self.player.pause();
            }
        }

        pub fn loop_count(&self) -> isize {
            unsafe { self.looper.loopCount() }
        }

        pub fn looper_status(&self) -> AVPlayerLooperStatus {
            unsafe { self.looper.status() }
        }

        pub fn attached_replica_count(&self) -> usize {
            self.attached_outputs.len()
        }

        pub fn surface_element(&self, object_fit: ObjectFit) -> Option<gpui::Surface> {
            self.current_frame
                .clone()
                .map(|frame| gpui::surface(frame).object_fit(object_fit))
        }
    }

    impl VideoSurfaceProvider for AmbientLoopPlayer {
        fn play(&mut self) {
            self.resume();
        }

        fn pause(&mut self) {
            self.pause_playback();
        }

        fn set_visible(&mut self, visible: bool) {
            if visible {
                if self.paused_for_occlusion {
                    self.paused_for_occlusion = false;
                    if !self.user_paused {
                        unsafe {
                            self.player.play();
                        }
                    }
                }
            } else if !self.paused_for_occlusion {
                self.paused_for_occlusion = true;
                unsafe {
                    self.player.pause();
                }
            }
        }

        fn is_paused_for_occlusion(&self) -> bool {
            self.paused_for_occlusion
        }

        fn rate(&self) -> f32 {
            unsafe { self.player.rate() }
        }

        fn poll_frame(&mut self) -> bool {
            if self.paused_for_occlusion {
                return false;
            }
            self.sync_replica_outputs();

            let Some(current_item) = (unsafe { self.player.currentItem() }) else {
                return false;
            };
            let output_idx = self.attach_output_for_item(&current_item);
            let item_time = unsafe { current_item.currentTime() };
            let output = &self.attached_outputs[output_idx].2;

            if let Some(cf_buf) = poll_output_frame(
                output,
                item_time,
                &mut self.stats,
                &mut self.seen_pts_millis,
            ) {
                self.current_frame = Some(cf_buf);
                true
            } else {
                false
            }
        }

        fn current_frame(&self) -> Option<SurfaceFrame> {
            self.current_frame
                .clone()
                .map(SurfaceFrame::from_pixel_buffer)
        }

        fn stats(&self) -> &DecodeStats {
            &self.stats
        }
    }

    impl Drop for AmbientLoopPlayer {
        fn drop(&mut self) {
            unsafe {
                self.player.pause();
                self.looper.disableLooping();
                for (_, item, output) in self.attached_outputs.drain(..) {
                    item.removeOutput(&output);
                }
            }
            self.current_frame = None;
        }
    }

    /// Seekable hardware video clip player backed by `AVPlayer` + `AVPlayerItemVideoOutput`
    /// (`420f` NV12 `IOSurface` `CVPixelBuffer` -> GPUI `surface()`).
    pub struct ClipVideoPlayer {
        player: Retained<AVPlayer>,
        item: Retained<AVPlayerItem>,
        output: Retained<AVPlayerItemVideoOutput>,
        current_frame: Option<CFRetained<CVPixelBuffer>>,
        stats: DecodeStats,
        seen_pts_millis: HashSet<i64>,
        paused_for_occlusion: bool,
        desired_rate: f32,
        was_playing_before_occlusion: bool,
    }

    impl ClipVideoPlayer {
        pub fn new(
            video_path: &Path,
            muted: bool,
            mtm: MainThreadMarker,
        ) -> Result<Self, PlatformError> {
            let url = file_url_for_path(video_path)?;
            let pixel_buffer_attrs = build_nv12_pixel_buffer_attributes();

            let (player, item, output) = unsafe {
                let item = AVPlayerItem::playerItemWithURL(&url, mtm);
                let output = AVPlayerItemVideoOutput::initWithPixelBufferAttributes(
                    AVPlayerItemVideoOutput::alloc(),
                    Some(&pixel_buffer_attrs),
                );
                output.setSuppressesPlayerRendering(true);
                item.addOutput(&output);

                let player = AVPlayer::playerWithPlayerItem(Some(&item), mtm);
                player.setMuted(muted);
                player.setAutomaticallyWaitsToMinimizeStalling(false);
                (player, item, output)
            };

            Ok(Self {
                player,
                item,
                output,
                current_frame: None,
                stats: DecodeStats::new(),
                seen_pts_millis: HashSet::new(),
                paused_for_occlusion: false,
                desired_rate: 1.0,
                was_playing_before_occlusion: false,
            })
        }

        /// Seeks accurately (zero tolerance) to `seconds` for frame-exact scrubbing.
        pub fn seek_seconds(&mut self, seconds: f64) {
            let target = cmtime_from_seconds(seconds);
            let zero = cmtime_zero();
            unsafe {
                self.player
                    .seekToTime_toleranceBefore_toleranceAfter(target, zero, zero);
            }
        }

        /// Returns the current playhead time in seconds.
        pub fn current_time_seconds(&self) -> f64 {
            let t = unsafe { self.item.currentTime() };
            cmtime_to_seconds(t).unwrap_or(0.0)
        }

        /// Returns the clip's duration in seconds once AVFoundation has loaded its header.
        pub fn duration_seconds(&self) -> Option<f64> {
            let d = unsafe { self.item.duration() };
            cmtime_to_seconds(d)
        }

        pub fn set_muted(&mut self, muted: bool) {
            unsafe {
                self.player.setMuted(muted);
            }
        }

        pub fn set_rate(&mut self, rate: f32) {
            self.desired_rate = rate.max(0.0);
            if !self.paused_for_occlusion {
                unsafe {
                    self.player.setRate(self.desired_rate);
                }
            }
        }

        /// Forces a pixel buffer read at the current item time even while paused (e.g. after a scrub).
        pub fn poll_scrub_frame(&mut self) -> bool {
            let item_time = unsafe { self.item.currentTime() };
            if let Some(cf_buf) = poll_output_frame(
                &self.output,
                item_time,
                &mut self.stats,
                &mut self.seen_pts_millis,
            ) {
                self.current_frame = Some(cf_buf);
                true
            } else {
                false
            }
        }

        pub fn surface_element(&self, object_fit: ObjectFit) -> Option<gpui::Surface> {
            self.current_frame
                .clone()
                .map(|frame| gpui::surface(frame).object_fit(object_fit))
        }
    }

    impl VideoSurfaceProvider for ClipVideoPlayer {
        fn play(&mut self) {
            self.paused_for_occlusion = false;
            self.was_playing_before_occlusion = true;
            unsafe {
                if (self.desired_rate - 1.0).abs() < 1e-4 {
                    self.player.play();
                } else {
                    self.player.setRate(self.desired_rate);
                }
            }
        }

        fn pause(&mut self) {
            self.was_playing_before_occlusion = false;
            unsafe {
                self.player.pause();
            }
        }

        fn set_visible(&mut self, visible: bool) {
            if visible {
                if self.paused_for_occlusion {
                    self.paused_for_occlusion = false;
                    if self.was_playing_before_occlusion {
                        self.play();
                    }
                }
            } else if !self.paused_for_occlusion {
                self.was_playing_before_occlusion = self.rate() > 0.0;
                self.paused_for_occlusion = true;
                unsafe {
                    self.player.pause();
                }
            }
        }

        fn is_paused_for_occlusion(&self) -> bool {
            self.paused_for_occlusion
        }

        fn rate(&self) -> f32 {
            unsafe { self.player.rate() }
        }

        fn poll_frame(&mut self) -> bool {
            if self.paused_for_occlusion {
                return false;
            }
            self.poll_scrub_frame()
        }

        fn current_frame(&self) -> Option<SurfaceFrame> {
            self.current_frame
                .clone()
                .map(SurfaceFrame::from_pixel_buffer)
        }

        fn stats(&self) -> &DecodeStats {
            &self.stats
        }
    }

    impl Drop for ClipVideoPlayer {
        fn drop(&mut self) {
            unsafe {
                self.player.pause();
                self.item.removeOutput(&self.output);
                self.player.replaceCurrentItemWithPlayerItem(None);
            }
            self.current_frame = None;
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod fallback {
    use super::{DecodeStats, SurfaceFrame, VideoSurfaceProvider};
    use crate::PlatformError;
    use std::path::Path;

    /// Honest non-macOS stub for ambient video loop playback.
    pub struct AmbientLoopPlayer {
        stats: DecodeStats,
        paused_for_occlusion: bool,
    }

    impl AmbientLoopPlayer {
        pub fn new(_video_path: &Path) -> Result<Self, PlatformError> {
            Err(PlatformError::Unavailable(
                "Zero-copy AVFoundation video surfaces require macOS.".into(),
            ))
        }
    }

    impl VideoSurfaceProvider for AmbientLoopPlayer {
        fn play(&mut self) {}
        fn pause(&mut self) {}
        fn set_visible(&mut self, visible: bool) {
            self.paused_for_occlusion = !visible;
        }
        fn is_paused_for_occlusion(&self) -> bool {
            self.paused_for_occlusion
        }
        fn rate(&self) -> f32 {
            0.0
        }
        fn poll_frame(&mut self) -> bool {
            false
        }
        fn current_frame(&self) -> Option<SurfaceFrame> {
            None
        }
        fn stats(&self) -> &DecodeStats {
            &self.stats
        }
    }

    /// Honest non-macOS stub for seekable clip playback.
    pub struct ClipVideoPlayer {
        stats: DecodeStats,
        paused_for_occlusion: bool,
    }

    impl ClipVideoPlayer {
        pub fn new(_video_path: &Path, _muted: bool) -> Result<Self, PlatformError> {
            Err(PlatformError::Unavailable(
                "Zero-copy AVFoundation video surfaces require macOS.".into(),
            ))
        }

        pub fn seek_seconds(&mut self, _seconds: f64) {}
        pub fn current_time_seconds(&self) -> f64 {
            0.0
        }
        pub fn duration_seconds(&self) -> Option<f64> {
            None
        }
    }

    impl VideoSurfaceProvider for ClipVideoPlayer {
        fn play(&mut self) {}
        fn pause(&mut self) {}
        fn set_visible(&mut self, visible: bool) {
            self.paused_for_occlusion = !visible;
        }
        fn is_paused_for_occlusion(&self) -> bool {
            self.paused_for_occlusion
        }
        fn rate(&self) -> f32 {
            0.0
        }
        fn poll_frame(&mut self) -> bool {
            false
        }
        fn current_frame(&self) -> Option<SurfaceFrame> {
            None
        }
        fn stats(&self) -> &DecodeStats {
            &self.stats
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub use fallback::{AmbientLoopPlayer, ClipVideoPlayer};
#[cfg(target_os = "macos")]
pub(crate) use macos::SurfacePool;
#[cfg(target_os = "macos")]
pub use macos::{AmbientLoopPlayer, ClipVideoPlayer};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_fourcc_prints_ascii_and_hex() {
        assert_eq!(format_fourcc(0x3432_3066), "420f");
        assert_eq!(format_fourcc(0x4247_5241), "BGRA");
        assert_eq!(format_fourcc(0x0001_0203), "0x00010203");
    }

    #[test]
    fn decode_stats_handles_zero_frames() {
        let stats = DecodeStats::new();
        assert_eq!(stats.avg_copy_ms(), 0.0);
        assert_eq!(stats.min_copy_ms(), 0.0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn nv12_pixel_buffer_attributes_build_cleanly() {
        let attrs = macos::build_nv12_pixel_buffer_attributes();
        assert_eq!(attrs.len(), 3);
    }
}
