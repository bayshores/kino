//! The keyboard's media keys and the macOS Now Playing panel. While a video previews, Now Playing
//! shows its name, length and place; the play/pause key plays and pauses the preview. Snapshot
//! and drive runs, and `KINO_NO_OUTSIDE=1`, turn this off, so a test never registers with macOS
//! (and nothing here plays sound).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

/// What a media key asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKeyAction {
    Play,
    Pause,
    Toggle,
}

/// What Now Playing shows for the open video.
#[derive(Clone, Debug, PartialEq)]
pub struct NowPlaying {
    pub title: String,
    pub duration_secs: f64,
    pub elapsed_secs: f64,
    pub playing: bool,
}

static DISABLED: AtomicBool = AtomicBool::new(false);
type KeyHandler = Box<dyn Fn(MediaKeyAction) + Send + Sync>;
static HANDLER: OnceLock<KeyHandler> = OnceLock::new();
static SHOWN: Mutex<Option<NowPlaying>> = Mutex::new(None);

/// Turns media keys and Now Playing off for this process (snapshot and drive runs).
pub fn disable_media_keys() {
    DISABLED.store(true, Ordering::Relaxed);
}

fn enabled() -> bool {
    !DISABLED.load(Ordering::Relaxed) && !crate::shell::is_outside_blocked()
}

/// Listens to the media keys; `handler` runs on the main thread for each press. Only the first
/// call registers. Returns whether the keys are listened to.
pub fn start_media_keys(handler: impl Fn(MediaKeyAction) + Send + Sync + 'static) -> bool {
    if !enabled() || HANDLER.set(Box::new(handler)).is_err() {
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        macos::register()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

fn dispatch(action: MediaKeyAction) {
    if let Some(handler) = HANDLER.get() {
        handler(action);
    }
}

/// Whether Now Playing needs telling: a new video, play or pause, a new length, or a jump
/// (macOS moves the place on by itself while playing, so a playing preview is not re-sent).
pub fn now_playing_changed(shown: Option<&NowPlaying>, next: Option<&NowPlaying>) -> bool {
    match (shown, next) {
        (None, None) => false,
        (Some(a), Some(b)) => {
            a.title != b.title
                || a.playing != b.playing
                || (a.duration_secs - b.duration_secs).abs() > 0.05
                || (!b.playing && (a.elapsed_secs - b.elapsed_secs).abs() > 0.05)
        }
        _ => true,
    }
}

/// Shows `info` in Now Playing (`None` clears it). Sends to macOS only when something the
/// panel shows changed; returns whether it sent.
pub fn set_now_playing(info: Option<NowPlaying>) -> bool {
    if !enabled() || HANDLER.get().is_none() {
        return false;
    }
    let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    // The panel appears when a preview starts, not for a video that was only opened.
    let first_is_paused = shown.is_none() && info.as_ref().is_some_and(|i| !i.playing);
    if first_is_paused || !now_playing_changed(shown.as_ref(), info.as_ref()) {
        return false;
    }
    #[cfg(target_os = "macos")]
    macos::show(info.as_ref());
    *shown = info;
    true
}

#[cfg(target_os = "macos")]
mod macos {
    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{msg_send, sel};
    use objc2_foundation::{NSDictionary, NSNumber, NSObject, NSString};

    use super::{MediaKeyAction, NowPlaying, dispatch};

    #[link(name = "MediaPlayer", kind = "framework")]
    unsafe extern "C" {
        static MPMediaItemPropertyTitle: &'static NSString;
        static MPMediaItemPropertyArtist: &'static NSString;
        static MPMediaItemPropertyPlaybackDuration: &'static NSString;
        static MPNowPlayingInfoPropertyElapsedPlaybackTime: &'static NSString;
        static MPNowPlayingInfoPropertyPlaybackRate: &'static NSString;
    }

    /// MPNowPlayingPlaybackState: playing 1, paused 2, stopped 3.
    const PLAYING: usize = 1;
    const PAUSED: usize = 2;
    const STOPPED: usize = 3;

    fn add_handler(command: &AnyObject, action: MediaKeyAction) {
        // MPRemoteCommandHandlerStatus: 0 is success.
        let block = RcBlock::new(move |_event: *mut AnyObject| -> isize {
            dispatch(action);
            0
        });
        // SAFETY: an MPRemoteCommand answers addTargetWithHandler: and setEnabled:; macOS
        // copies the block and keeps it for the life of the process.
        unsafe {
            let _token: *mut AnyObject = msg_send![command, addTargetWithHandler: &*block];
            let _: () = msg_send![command, setEnabled: true];
        }
    }

    pub fn register() -> bool {
        let Some(class) = AnyClass::get(c"MPRemoteCommandCenter") else {
            return false;
        };
        // SAFETY: sharedCommandCenter returns the process's command center.
        let center: Option<Retained<AnyObject>> = unsafe { msg_send![class, sharedCommandCenter] };
        let Some(center) = center else { return false };
        for (selector, action) in [
            (sel!(playCommand), MediaKeyAction::Play),
            (sel!(pauseCommand), MediaKeyAction::Pause),
            (sel!(togglePlayPauseCommand), MediaKeyAction::Toggle),
        ] {
            // SAFETY: each of these selectors returns an MPRemoteCommand owned by the center.
            let command: Option<Retained<AnyObject>> =
                unsafe { msg_send![&*center, performSelector: selector] };
            if let Some(command) = command {
                add_handler(&command, action);
            }
        }
        true
    }

    pub fn show(info: Option<&NowPlaying>) {
        let Some(class) = AnyClass::get(c"MPNowPlayingInfoCenter") else {
            return;
        };
        // SAFETY: defaultCenter returns the process's Now Playing center.
        let center: Option<Retained<AnyObject>> = unsafe { msg_send![class, defaultCenter] };
        let Some(center) = center else { return };
        let Some(info) = info else {
            // SAFETY: setNowPlayingInfo: takes nil to clear; setPlaybackState: an NSUInteger.
            unsafe {
                let _: () = msg_send![&*center, setNowPlayingInfo: std::ptr::null::<AnyObject>()];
                let _: () = msg_send![&*center, setPlaybackState: STOPPED];
            }
            return;
        };
        let number =
            |value: f64| Retained::into_super(Retained::into_super(NSNumber::new_f64(value)));
        let text = |value: &str| Retained::into_super(NSString::from_str(value));
        // SAFETY: the MediaPlayer key constants are immutable NSStrings set by the framework.
        let keys: [&NSString; 5] = unsafe {
            [
                MPMediaItemPropertyTitle,
                MPMediaItemPropertyArtist,
                MPMediaItemPropertyPlaybackDuration,
                MPNowPlayingInfoPropertyElapsedPlaybackTime,
                MPNowPlayingInfoPropertyPlaybackRate,
            ]
        };
        let values: [Retained<NSObject>; 5] = [
            text(&info.title),
            text("kino"),
            number(info.duration_secs.max(0.0)),
            number(info.elapsed_secs.max(0.0)),
            number(if info.playing { 1.0 } else { 0.0 }),
        ];
        let dict = NSDictionary::<NSString, NSObject>::from_retained_objects(&keys, &values);
        let state = if info.playing { PLAYING } else { PAUSED };
        // SAFETY: setNowPlayingInfo: takes an NSDictionary of the keys above.
        unsafe {
            let _: () = msg_send![&*center, setNowPlayingInfo: &*dict];
            let _: () = msg_send![&*center, setPlaybackState: state];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video(title: &str, elapsed: f64, playing: bool) -> NowPlaying {
        NowPlaying {
            title: title.to_string(),
            duration_secs: 12.0,
            elapsed_secs: elapsed,
            playing,
        }
    }

    #[test]
    fn now_playing_is_resent_only_when_what_it_shows_changes() {
        let playing = video("Launch", 1.0, true);
        assert!(now_playing_changed(None, Some(&playing)));
        // A playing preview moves on by itself: the newer place is not sent.
        assert!(!now_playing_changed(
            Some(&playing),
            Some(&video("Launch", 4.0, true))
        ));
        assert!(now_playing_changed(
            Some(&playing),
            Some(&video("Launch", 4.0, false))
        ));
        assert!(now_playing_changed(
            Some(&video("Launch", 4.0, false)),
            Some(&video("Launch", 6.0, false))
        ));
        assert!(now_playing_changed(
            Some(&playing),
            Some(&video("Teaser", 1.0, true))
        ));
        assert!(now_playing_changed(Some(&playing), None));
        // Disabled (as in tests and snapshot runs), nothing reaches macOS.
        disable_media_keys();
        assert!(!start_media_keys(|_| {}));
        assert!(!set_now_playing(Some(playing)));
    }
}
