//! Reads the live picture `kino-recorder` publishes while it records (`watch` in
//! `swift/kino-recorder.swift`): a small copy of what is being filmed, ready for `gpui::surface`.
//!
//! The helper writes into two slots in shared memory, in turn. Each slot has a state number: odd
//! while it is being written, even when complete. The reader checks that number before and after
//! copying a slot, so it never hands out a picture that is half old and half new.

use serde_json::Value;

use crate::PlatformError;
use crate::video_surface::SurfaceFrame;

/// The newest live picture, copied into a few reused buffers. Dropping it lets the memory go.
pub struct LivePictureReader {
    #[cfg(target_os = "macos")]
    inner: macos::Reader,
}

impl LivePictureReader {
    /// Opens the shared memory a `watch {on:true}` answer names, then takes the name away: from
    /// here on nothing is left behind, however either program ends.
    pub fn open(answer: &Value) -> Result<Self, PlatformError> {
        let name = answer.get("shm").and_then(Value::as_str).unwrap_or("");
        let bytes = answer.get("bytes").and_then(Value::as_u64).unwrap_or(0);
        #[cfg(target_os = "macos")]
        {
            Ok(Self {
                inner: macos::Reader::open(name, bytes)?,
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (name, bytes);
            Err(PlatformError::Unavailable(
                "The live picture is only on macOS.".into(),
            ))
        }
    }

    /// The newest picture, or `None` when nothing new came since the last one. Never waits.
    pub fn newest(&mut self) -> Option<SurfaceFrame> {
        #[cfg(target_os = "macos")]
        {
            self.inner.newest()
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::sync::atomic::{AtomicU64, Ordering, fence};

    use crate::PlatformError;
    use crate::script_host::ShmFrameReader;
    use crate::video_surface::{SurfaceFrame, SurfacePool};

    // The same numbers as `LiveLayout` in swift/kino-recorder.swift.
    pub(super) const MAX_SIDE: usize = 960;
    pub(super) const PIXEL_START: usize = 4096;
    pub(super) const SLOT_BYTES: usize = MAX_SIDE * MAX_SIDE * 3 / 2;
    pub(super) const REGION_BYTES: usize = PIXEL_START + 2 * SLOT_BYTES;

    pub(super) struct Reader {
        /// Keeps the memory at `base` mapped for as long as the reader lives.
        _memory: ShmFrameReader,
        base: *const u8,
        seen: u64,
        pool: Option<SurfacePool>,
    }

    // SAFETY: the mapped memory and the CoreVideo pool may be used from any thread, and every use
    // goes through `&mut self`, so only one thread uses them at a time.
    unsafe impl Send for Reader {}

    impl Reader {
        pub(super) fn open(name: &str, bytes: u64) -> Result<Self, PlatformError> {
            if name.is_empty() || bytes != REGION_BYTES as u64 {
                return Err(PlatformError::Platform(
                    "The kino-recorder helper is from another kino: its live picture has another shape."
                        .into(),
                ));
            }
            let mut memory = ShmFrameReader::new();
            let base = memory.map(name, REGION_BYTES)?;
            memory.unlink();
            Ok(Self {
                _memory: memory,
                base,
                seen: 0,
                pool: None,
            })
        }

        fn number_at(&self, offset: usize) -> u64 {
            // SAFETY: `_memory` keeps REGION_BYTES mapped, and the offsets used are aligned to 8 and
            // inside the first page. Relaxed is the ordering allowed on read-only memory.
            unsafe { AtomicU64::from_ptr(self.base.add(offset) as *mut u64) }
                .load(Ordering::Relaxed)
        }

        pub(super) fn newest(&mut self) -> Option<SurfaceFrame> {
            // A second try is only needed when two newer pictures came during one copy.
            for _ in 0..3 {
                let number = self.number_at(0);
                if number == 0 || number == self.seen {
                    return None;
                }
                fence(Ordering::Acquire);
                let slot = (number % 2) as usize;
                let header = 64 * (slot + 1);
                let complete = number.wrapping_mul(2);
                if self.number_at(header) != complete {
                    continue;
                }
                fence(Ordering::Acquire);
                let size = self.number_at(header + 8);
                let (width, height) = ((size & 0xffff_ffff) as usize, (size >> 32) as usize);
                let fits = |side: usize| (2..=MAX_SIDE).contains(&side) && side.is_multiple_of(2);
                if !fits(width) || !fits(height) {
                    return None;
                }
                if self.pool.as_ref().map(SurfacePool::size) != Some((width, height)) {
                    self.pool = SurfacePool::new(width, height);
                }
                // SAFETY: a slot holds MAX_SIDE x MAX_SIDE pixels, and both sides are within that.
                let frame = unsafe {
                    let pixels = self.base.add(PIXEL_START + slot * SLOT_BYTES);
                    self.pool.as_ref()?.copy_nv12(pixels)?
                };
                fence(Ordering::Acquire);
                if self.number_at(header) == complete {
                    self.seen = number;
                    return Some(frame);
                }
            }
            None
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::LivePictureReader;
    use super::macos::{PIXEL_START, REGION_BYTES, SLOT_BYTES};
    use crate::script_host::TestRegion;
    use crate::video_surface::SurfaceFrame;
    use objc2_core_video::*;
    use serde_json::json;
    use std::sync::atomic::{Ordering, fence};

    /// Writes one number of the layout, as the helper does.
    fn put(region: &TestRegion, offset: usize, value: u64) {
        assert!(offset + 8 <= PIXEL_START);
        // SAFETY: inside the region's first page, aligned to 8.
        unsafe { (region.ptr.add(offset) as *mut u64).write_volatile(value) }
    }

    /// Writes picture `number` with every byte `value`; `complete` false stops halfway.
    fn publish(region: &TestRegion, number: u64, size: (u64, u64), value: u8, complete: bool) {
        let slot = (number % 2) as usize;
        let header = 64 * (slot + 1);
        put(region, header, number * 2 - 1);
        fence(Ordering::SeqCst);
        put(region, header + 8, size.0 | (size.1 << 32));
        // SAFETY: one whole slot, inside the region.
        unsafe {
            let pixels = region.ptr.add(PIXEL_START + slot * SLOT_BYTES);
            std::ptr::write_bytes(pixels, value, SLOT_BYTES);
        }
        fence(Ordering::SeqCst);
        if complete {
            put(region, header, number * 2);
        }
        fence(Ordering::SeqCst);
        put(region, 0, number);
    }

    fn open(region: &TestRegion) -> LivePictureReader {
        LivePictureReader::open(&json!({ "shm": region.name, "bytes": REGION_BYTES }))
            .expect("open")
    }

    /// Width, height and the first byte of a picture.
    fn seen(frame: &SurfaceFrame) -> (usize, usize, u8) {
        let kept = frame.clone().into_pixel_buffer();
        let buffer = &*kept;
        // SAFETY: the buffer is locked while its first byte is read.
        unsafe {
            CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly);
            let first = *(CVPixelBufferGetBaseAddressOfPlane(buffer, 0) as *const u8);
            CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly);
            (
                CVPixelBufferGetWidth(buffer),
                CVPixelBufferGetHeight(buffer),
                first,
            )
        }
    }

    #[test]
    fn hands_over_whole_pictures_once_in_the_form_gpui_draws() {
        let region = TestRegion::create("live", REGION_BYTES);
        let mut reader = open(&region);
        assert!(reader.newest().is_none(), "nothing published yet");

        publish(&region, 1, (960, 600), 40, true);
        let frame = reader.newest().expect("the first picture");
        assert_eq!(seen(&frame), (960, 600, 40));
        let kept = frame.clone().into_pixel_buffer();
        let buffer = &*kept;
        assert_eq!(
            CVPixelBufferGetPixelFormatType(buffer),
            kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
        );
        assert!(CVPixelBufferGetIOSurface(Some(buffer)).is_some());
        assert!(reader.newest().is_none(), "the same picture is not new");

        // Half-written pictures are never handed over; the next whole one is.
        publish(&region, 2, (960, 600), 50, false);
        assert!(reader.newest().is_none());
        publish(&region, 3, (480, 960), 60, true);
        assert_eq!(seen(&reader.newest().expect("whole")), (480, 960, 60));
        assert_eq!(
            seen(&frame),
            (960, 600, 40),
            "a kept picture stays as it was"
        );
    }

    #[test]
    fn a_picture_overwritten_during_the_copy_is_thrown_away() {
        let region = TestRegion::create("torn", REGION_BYTES);
        let mut reader = open(&region);
        let mut whole = 0;
        std::thread::scope(|scope| {
            // Far faster than 30 a second, so slots change while they are being read.
            let writer = scope.spawn(|| {
                for number in 1..=8000 {
                    publish(&region, number, (960, 960), number as u8, true);
                }
            });
            loop {
                // Asked before reading: once the writer is done nothing overwrites its last
                // picture, so at least that one always arrives whole.
                let finished = writer.is_finished();
                let Some(frame) = reader.newest() else {
                    if finished {
                        break;
                    }
                    continue;
                };
                let kept = frame.clone().into_pixel_buffer();
                let buffer = &*kept;
                // SAFETY: the buffer is locked, and a row has 960 bytes.
                unsafe {
                    CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly);
                    let first = *(CVPixelBufferGetBaseAddressOfPlane(buffer, 0) as *const u8);
                    for (plane, rows) in [(0, 960), (1, 480)] {
                        let start = CVPixelBufferGetBaseAddressOfPlane(buffer, plane) as *const u8;
                        let stride = CVPixelBufferGetBytesPerRowOfPlane(buffer, plane);
                        assert!((0..rows).all(|row| *start.add(row * stride) == first));
                    }
                    CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly);
                }
                whole += 1;
            }
        });
        assert!(whole > 0, "some pictures arrive whole");
    }

    #[test]
    fn keeps_to_its_size_and_memory_limits() {
        let region = TestRegion::create("limit", REGION_BYTES);
        let mut reader = open(&region);
        for (number, size) in [(1, (962, 600)), (2, (0, 600)), (3, (959, 600))] {
            publish(&region, number, size, 1, true);
            assert!(reader.newest().is_none(), "{size:?}");
        }
        // Whoever keeps every picture gets no more after a few, until one is let go.
        let mut kept = Vec::new();
        for number in 4..40 {
            publish(&region, number, (64, 64), 1, true);
            kept.extend(reader.newest());
        }
        assert_eq!(kept.len(), crate::video_surface::SurfacePool::MOST);
        kept.pop();
        assert!(reader.newest().is_some());

        let small = json!({ "shm": region.name, "bytes": 4096 });
        assert!(LivePictureReader::open(&small).is_err());
    }

    #[test]
    fn opening_takes_the_name_away() {
        let region = TestRegion::create("unlink", REGION_BYTES);
        let mut reader = open(&region);
        let again = json!({ "shm": region.name, "bytes": REGION_BYTES });
        assert!(LivePictureReader::open(&again).is_err(), "no name is left");
        publish(&region, 1, (64, 64), 7, true);
        assert!(reader.newest().is_some(), "what was opened keeps working");
    }
}
