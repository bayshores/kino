//! Memory that this process shares with a helper: pictures go through it without being copied into
//! a message.

use std::collections::HashMap;
use std::ffi::CString;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

use crate::PlatformError;
use crate::script_host::InputPicture;

/// Shared memory that this process writes and a helper reads; gone when dropped.
pub(crate) struct SharedRegion {
    pub(crate) name: String,
    pub(crate) ptr: *mut u8,
    len: usize,
}

// SAFETY: the memory is made to be shared; whoever writes orders the writes (a helper reads only
// after it was told to).
unsafe impl Send for SharedRegion {}
// SAFETY: as above.
unsafe impl Sync for SharedRegion {}

impl SharedRegion {
    #[cfg(not(unix))]
    pub(crate) fn create(_name: &str, _len: usize) -> std::io::Result<Self> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    /// A new region named `name` and this process, at most 31 letters in all on macOS.
    #[cfg(unix)]
    pub(crate) fn create(name: &str, len: usize) -> std::io::Result<Self> {
        unsafe extern "C" {
            fn shm_open(
                name: *const std::ffi::c_char,
                oflag: std::ffi::c_int,
                ...
            ) -> std::ffi::c_int;
            fn ftruncate(fd: std::ffi::c_int, length: i64) -> std::ffi::c_int;
            fn mmap(
                addr: *mut std::ffi::c_void,
                len: usize,
                prot: std::ffi::c_int,
                flags: std::ffi::c_int,
                fd: std::ffi::c_int,
                offset: i64,
            ) -> *mut std::ffi::c_void;
            fn close(fd: std::ffi::c_int) -> std::ffi::c_int;
            fn shm_unlink(name: *const std::ffi::c_char) -> std::ffi::c_int;
        }
        // The one flag here whose number differs: Linux reads 0x200 as "empty the file".
        const O_CREAT: std::ffi::c_int = if cfg!(target_os = "macos") {
            0x0200
        } else {
            0x40
        };
        const O_RDWR: std::ffi::c_int = 0x0002;
        const PROT_READ_WRITE: std::ffi::c_int = 1 | 2;
        const MAP_SHARED: std::ffi::c_int = 1;

        let name = format!("{name}_{}", std::process::id());
        let c_name = CString::new(name.as_str())?;
        // SAFETY: plain libc calls on a new region of `len` bytes, each checked.
        unsafe {
            let fd = shm_open(c_name.as_ptr(), O_CREAT | O_RDWR, 0o600 as std::ffi::c_uint);
            if fd < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if ftruncate(fd, len as i64) != 0 {
                let error = std::io::Error::last_os_error();
                close(fd);
                shm_unlink(c_name.as_ptr());
                return Err(error);
            }
            let ptr = mmap(
                std::ptr::null_mut(),
                len,
                PROT_READ_WRITE,
                MAP_SHARED,
                fd,
                0,
            );
            let error = std::io::Error::last_os_error();
            close(fd);
            if ptr.is_null() || ptr as isize == -1 {
                shm_unlink(c_name.as_ptr());
                return Err(error);
            }
            Ok(Self {
                name,
                ptr: ptr as *mut u8,
                len,
            })
        }
    }
}

#[cfg(unix)]
impl Drop for SharedRegion {
    fn drop(&mut self) {
        unsafe extern "C" {
            fn munmap(addr: *mut std::ffi::c_void, len: usize) -> std::ffi::c_int;
            fn shm_unlink(name: *const std::ffi::c_char) -> std::ffi::c_int;
        }
        let Ok(name) = CString::new(self.name.as_str()) else {
            return;
        };
        // SAFETY: `ptr` and `len` come from `create`.
        unsafe {
            munmap(self.ptr as *mut _, self.len);
            shm_unlink(name.as_ptr());
        }
    }
}

/// The pictures a script host was given, one region an input, written again only when they change.
#[derive(Default)]
pub(crate) struct PictureShelf(HashMap<String, (SharedRegion, u64)>);

impl PictureShelf {
    /// Puts `pictures` where the host reads them, and says where that is.
    pub(crate) fn lay_out(&mut self, pictures: &[InputPicture]) -> Result<Value, PlatformError> {
        static MADE: AtomicU64 = AtomicU64::new(0);
        let mut said = Vec::new();
        for picture in pictures {
            let (key, (width, height)) = (&picture.key, picture.size);
            let rgba = &picture.rgba;
            if rgba.is_empty() || rgba.len() != width as usize * height as usize * 4 {
                let words = format!("the picture of input \"{key}\" is not {width} by {height}");
                return Err(PlatformError::Platform(words));
            }
            if self
                .0
                .get(key)
                .is_none_or(|(region, _)| region.len < rgba.len())
            {
                let name = format!(
                    "/kino_in{}",
                    MADE.fetch_add(1, Ordering::Relaxed) % 1_000_000
                );
                let region = SharedRegion::create(&name, rgba.len()).map_err(PlatformError::Io)?;
                self.0.insert(key.clone(), (region, 0));
            }
            let Some((region, stamp)) = self.0.get_mut(key) else {
                continue;
            };
            if *stamp != picture.stamp || picture.stamp == 0 {
                // SAFETY: the region is at least as long, and the host reads only while it draws.
                unsafe { std::ptr::copy_nonoverlapping(rgba.as_ptr(), region.ptr, rgba.len()) };
                *stamp = picture.stamp;
            }
            said.push(json!({
                "key": key, "shm": region.name, "width": width, "height": height,
                "stamp": picture.stamp.to_string(),
            }));
        }
        Ok(Value::Array(said))
    }
}
