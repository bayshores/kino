//! The app icon the person picked, in the Dock: on the running app, and through a Dock plug-in
//! while kino is closed.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use kino_schema::AppIcon;

use crate::shell::is_outside_blocked;

/// Whether picks are kept for the Dock while kino is closed.
static KEEPS: AtomicBool = AtomicBool::new(false);

/// Keeps every icon shown from now on in the Dock after kino quits. Only for the app on the
/// person's own data folder: a test run on another folder must not change their Dock.
pub fn keep_dock_icon_when_closed() {
    KEEPS.store(true, Ordering::Relaxed);
}

/// The picture file of an app icon.
pub fn app_icon_file(icon: AppIcon) -> Option<PathBuf> {
    crate::discover_asset(&format!("app-icons/{}.webp", icon.id()), None)
}

/// Shows `icon` in the Dock and the app switcher while kino runs, and, after
/// `keep_dock_icon_when_closed`, leaves its name for the Dock plug-in (`swift/kino-dock-tile.swift`),
/// which shows it while kino is closed. Finder keeps the app bundle's own icon, the default one.
pub fn set_dock_icon(icon: AppIcon) {
    static SHOWN: Mutex<AppIcon> = Mutex::new(AppIcon::Countdown);
    if is_outside_blocked() {
        return;
    }
    #[cfg(target_os = "macos")]
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
        if *shown != icon && macos::set_dock_icon(mtm, icon) {
            *shown = icon;
        }
        if KEEPS.load(Ordering::Relaxed) {
            macos::keep_dock_icon(icon);
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (icon, &SHOWN);
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use kino_schema::AppIcon;
    use objc2::rc::Retained;
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::{NSBundle, NSDistributedNotificationCenter, NSString, NSUserDefaults};

    /// The picture of an icon as macOS reads it.
    pub(super) fn dock_picture(icon: AppIcon) -> Option<Retained<NSImage>> {
        let file = super::app_icon_file(icon)?;
        let path = NSString::from_str(file.to_str()?);
        NSImage::initWithContentsOfFile(NSImage::alloc(), &path).filter(|image| image.isValid())
    }

    /// Whether the Dock now shows `icon`.
    pub(super) fn set_dock_icon(mtm: MainThreadMarker, icon: AppIcon) -> bool {
        // No picture of its own means the app bundle's icon, which is the default one.
        let picture = match icon {
            AppIcon::Countdown => None,
            other => match dock_picture(other) {
                Some(picture) => Some(picture),
                None => return false,
            },
        };
        let app = NSApplication::sharedApplication(mtm);
        // SAFETY: called on the main thread with a valid picture, or none for the bundle's icon.
        unsafe { app.setApplicationIconImage(picture.as_deref()) };
        true
    }

    /// Tells the Dock plug-in which icon to show while kino is closed. Only the packaged app has
    /// the plug-in, and only it has preferences of its own to write to.
    pub(super) fn keep_dock_icon(icon: AppIcon) {
        let bundle = NSBundle::mainBundle();
        let Some(id) = bundle.bundleIdentifier() else {
            return;
        };
        let saved = NSUserDefaults::standardUserDefaults();
        if save_dock_icon(&saved, icon) {
            // The plug-in is another program: it reads what macOS has, not what kino still holds.
            saved.synchronize();
            let name = NSString::from_str(&format!("{id}.app-icon"));
            let center = NSDistributedNotificationCenter::defaultCenter();
            // SAFETY: a plain name with no object, which any program may post.
            unsafe { center.postNotificationName_object(&name, None) };
        }
    }

    /// Whether the saved name of the icon changed.
    pub(super) fn save_dock_icon(saved: &NSUserDefaults, icon: AppIcon) -> bool {
        let key = NSString::from_str("AppIcon");
        let name = NSString::from_str(icon.id());
        if saved.stringForKey(&key).as_deref() == Some(&*name) {
            return false;
        }
        // SAFETY: a string is a property list value, which is what preferences keep.
        unsafe { saved.setObject_forKey(Some(&name), &key) };
        true
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use objc2::AnyThread;
    use objc2_foundation::{NSString, NSUserDefaults};

    use super::*;

    #[test]
    fn macos_reads_every_app_icon() {
        for icon in AppIcon::ALL {
            assert!(macos::dock_picture(icon).is_some(), "{}", icon.id());
        }
    }

    #[test]
    fn the_dock_plug_in_reads_the_icon_kino_saves() {
        let suite = NSString::from_str(&format!("org.kino.test.dock-{}", std::process::id()));
        let saved = NSUserDefaults::initWithSuiteName(NSUserDefaults::alloc(), Some(&suite))
            .expect("preferences of the test");
        assert!(macos::save_dock_icon(&saved, AppIcon::JumpCut));
        assert!(!macos::save_dock_icon(&saved, AppIcon::JumpCut));
        let name = saved.stringForKey(&NSString::from_str("AppIcon"));
        assert_eq!(
            name.map(|n| n.to_string()).as_deref(),
            Some(AppIcon::JumpCut.id())
        );
        saved.removePersistentDomainForName(&suite);

        // The app names the plug-in, the package has it, and it reads the same key and default.
        let plug_in = include_str!("../swift/kino-dock-tile.swift");
        assert!(plug_in.contains("\"AppIcon\""));
        assert!(plug_in.contains(&format!("pick != \"{}\"", AppIcon::Countdown.id())));
        let file = "kino-dock-tile.docktileplugin";
        assert!(include_str!("../../../packaging/Info.plist").contains(file));
        assert!(include_str!("../../../scripts/package-macos-app.sh").contains(file));
    }
}
