//! Reads the live picture `kino-recorder` publishes while it records (`watch` in
//! `swift/kino-recorder.swift`): a small copy of what is being filmed, handed over as plain pixels.
//!
//! The helper writes into two slots in shared memory, in turn. Each slot has a state number: odd
//! while it is being written, even when complete. The reader checks that number before and after
//! copying a slot, so it never hands out a picture that is half old and half new.

use serde_json::Value;

use crate::PlatformError;

/// One live picture: `width * height` pixels of blue, green, red and opaque alpha.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LivePicture {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Reads the newest live picture. Dropping it lets the memory go.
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

    /// The newest picture, or `None` when nothing new came since the last one. Never waits, but it
    /// turns the colors into pixels, so call it off the window's thread.
    pub fn newest(&mut self) -> Option<LivePicture> {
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

    use super::LivePicture;
    use crate::PlatformError;
    use crate::script_host::ShmFrameReader;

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
        /// The slot as it was copied, used again for each picture.
        copy: Vec<u8>,
    }

    // SAFETY: the mapped memory may be used from any thread, and every use goes
    // through `&mut self`, so only one thread uses it at a time.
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
                copy: Vec::new(),
            })
        }

        fn number_at(&self, offset: usize) -> u64 {
            // SAFETY: `_memory` keeps REGION_BYTES mapped, and the offsets used are aligned to 8 and
            // inside the first page. Relaxed is the ordering allowed on read-only memory.
            unsafe { AtomicU64::from_ptr(self.base.add(offset) as *mut u64) }
                .load(Ordering::Relaxed)
        }

        pub(super) fn newest(&mut self) -> Option<LivePicture> {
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
                self.copy.resize(width * height * 3 / 2, 0);
                // SAFETY: a slot holds MAX_SIDE x MAX_SIDE pixels, and both sides are within that.
                // The helper may write it meanwhile; the copy is then thrown away below.
                unsafe {
                    let pixels = self.base.add(PIXEL_START + slot * SLOT_BYTES);
                    let to = self.copy.as_mut_ptr();
                    std::ptr::copy_nonoverlapping(pixels, to, self.copy.len());
                }
                fence(Ordering::Acquire);
                if self.number_at(header) == complete {
                    self.seen = number;
                    return Some(LivePicture {
                        width: width as u32,
                        height: height as u32,
                        bgra: super::bgra_of(&self.copy, width, height),
                    });
                }
            }
            None
        }
    }
}

/// The pixels of a picture that has `height` rows of brightness, then half as many rows of color
/// (blue and red difference, one pair for four pixels): full range, BT.601, as the helper asks
/// for.
#[cfg(target_os = "macos")]
fn bgra_of(picture: &[u8], width: usize, height: usize) -> Vec<u8> {
    let (light, color) = picture.split_at(width * height);
    let mut pixels = Vec::with_capacity(width * height * 4);
    for (row, line) in light.chunks_exact(width).enumerate() {
        let pairs = color[row / 2 * width..][..width].as_chunks::<2>().0;
        for (two, pair) in line.as_chunks::<2>().0.iter().zip(pairs) {
            // In 1/65536 parts, so whole numbers are enough.
            let (cb, cr) = (i32::from(pair[0]) - 128, i32::from(pair[1]) - 128);
            let (blue, red) = (cb * 116_130, cr * 91_881);
            let green = -cb * 22_554 - cr * 46_802;
            for light in two {
                let light = (i32::from(*light) << 16) + (1 << 15);
                let part = |change: i32| ((light + change) >> 16).clamp(0, 255) as u8;
                pixels.extend_from_slice(&[part(blue), part(green), part(red), 255]);
            }
        }
    }
    pixels
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::macos::{PIXEL_START, REGION_BYTES, SLOT_BYTES};
    use super::{LivePicture, LivePictureReader, bgra_of};
    use crate::shared_region::SharedRegion;
    use serde_json::json;
    use std::sync::atomic::{Ordering, fence};

    /// Writes one number of the layout, as the helper does.
    fn put(region: &SharedRegion, offset: usize, value: u64) {
        assert!(offset + 8 <= PIXEL_START);
        // SAFETY: inside the region's first page, aligned to 8.
        unsafe { (region.ptr.add(offset) as *mut u64).write_volatile(value) }
    }

    /// Writes picture `number` with every byte `value`; `complete` false stops halfway.
    fn publish(region: &SharedRegion, number: u64, size: (u64, u64), value: u8, complete: bool) {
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

    fn open(region: &SharedRegion) -> LivePictureReader {
        LivePictureReader::open(&json!({ "shm": region.name, "bytes": REGION_BYTES }))
            .expect("open")
    }

    /// Width, height and the green of the first pixel, which follows the byte the slot is full of.
    fn seen(picture: &LivePicture) -> (u32, u32, u8) {
        assert_eq!(
            picture.bgra.len() as u32,
            picture.width * picture.height * 4
        );
        (picture.width, picture.height, picture.bgra[1])
    }

    fn green(value: u8) -> u8 {
        bgra_of(&[value; 6], 2, 2)[1]
    }

    /// Black, white, gray, and pure red as kino-recorder's colors have it.
    #[test]
    fn turns_the_colors_into_pixels() {
        let first = |light, cb, cr| {
            let pixels = bgra_of(&[light, light, light, light, cb, cr], 2, 2);
            assert_eq!(pixels.len(), 16);
            [pixels[0], pixels[1], pixels[2], pixels[3]]
        };
        assert_eq!(first(0, 128, 128), [0, 0, 0, 255]);
        assert_eq!(first(255, 128, 128), [255, 255, 255, 255]);
        assert_eq!(first(90, 128, 128), [90, 90, 90, 255]);
        let [blue, green, red, _] = first(76, 85, 255);
        assert!(
            blue <= 1 && green <= 1 && red >= 253,
            "{blue} {green} {red}"
        );
    }

    #[test]
    fn hands_over_whole_pictures_once() {
        let region = SharedRegion::create("/kino_test_live", REGION_BYTES).unwrap();
        let mut reader = open(&region);
        assert!(reader.newest().is_none(), "nothing published yet");

        publish(&region, 1, (960, 600), 40, true);
        let frame = reader.newest().expect("the first picture");
        assert_eq!(seen(&frame), (960, 600, green(40)));
        assert!(reader.newest().is_none(), "the same picture is not new");

        // Half-written pictures are never handed over; the next whole one is.
        publish(&region, 2, (960, 600), 50, false);
        assert!(reader.newest().is_none());
        publish(&region, 3, (480, 960), 60, true);
        assert_eq!(
            seen(&reader.newest().expect("whole")),
            (480, 960, green(60))
        );
    }

    #[test]
    fn a_picture_overwritten_during_the_copy_is_thrown_away() {
        let region = SharedRegion::create("/kino_test_torn", REGION_BYTES).unwrap();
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
                // The top half and the bottom half have one color, made from one byte.
                let start = &frame.bgra[..4];
                assert!(
                    frame
                        .bgra
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .all(|pixel| pixel == start)
                );
                whole += 1;
            }
        });
        assert!(whole > 0, "some pictures arrive whole");
    }

    #[test]
    fn keeps_to_its_size_limits() {
        let region = SharedRegion::create("/kino_test_limit", REGION_BYTES).unwrap();
        let mut reader = open(&region);
        for (number, size) in [(1, (962, 600)), (2, (0, 600)), (3, (959, 600))] {
            publish(&region, number, size, 1, true);
            assert!(reader.newest().is_none(), "{size:?}");
        }
        publish(&region, 4, (64, 64), 1, true);
        assert!(reader.newest().is_some());

        let small = json!({ "shm": region.name, "bytes": 4096 });
        assert!(LivePictureReader::open(&small).is_err());
    }

    #[test]
    fn opening_takes_the_name_away() {
        let region = SharedRegion::create("/kino_test_unlink", REGION_BYTES).unwrap();
        let mut reader = open(&region);
        let again = json!({ "shm": region.name, "bytes": REGION_BYTES });
        assert!(LivePictureReader::open(&again).is_err(), "no name is left");
        publish(&region, 1, (64, 64), 7, true);
        assert!(reader.newest().is_some(), "what was opened keeps working");
    }
}
