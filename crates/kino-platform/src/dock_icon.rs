//! The app icon the person picked: on the running app, and while kino is closed on the app file
//! (Finder, Spotlight) and in the Dock.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use kino_schema::AppIcon;

use crate::shell::is_outside_blocked;

/// Whether picks are kept for when kino is closed.
static KEEPS: AtomicBool = AtomicBool::new(false);

/// Keeps every icon shown from now on after kino quits. Only for the app on the person's own data
/// folder: a test run on another folder must not change their icon.
pub fn keep_app_icon_when_closed() {
    KEEPS.store(true, Ordering::Relaxed);
}

/// The picture file of an app icon.
pub fn app_icon_file(icon: AppIcon) -> Option<PathBuf> {
    crate::discover_asset(&format!("app-icons/{}.webp", icon.id()), None)
}

/// Shows `icon` in the Dock and the app switcher while kino runs. After `keep_app_icon_when_closed`
/// it also becomes the app file's icon, and its name is left for the Dock plug-in
/// (`swift/kino-dock-tile.swift`), which changes the Dock at once.
pub fn set_dock_icon(icon: AppIcon) {
    static SHOWN: Mutex<AppIcon> = Mutex::new(AppIcon::Countdown);
    static KEPT: Mutex<Option<AppIcon>> = Mutex::new(None);
    if is_outside_blocked() {
        return;
    }
    #[cfg(target_os = "macos")]
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
        if *shown != icon && macos::set_dock_icon(mtm, icon) {
            *shown = icon;
        }
        // Once per pick: the app asks for its icon again with every change on screen.
        let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        if KEEPS.load(Ordering::Relaxed) && *kept != Some(icon) {
            *kept = Some(icon);
            macos::keep_app_icon(icon);
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (icon, &SHOWN, &KEPT);
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::path::{Path, PathBuf};

    use kino_schema::AppIcon;
    use objc2::rc::Retained;
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage, NSWorkspace, NSWorkspaceIconCreationOptions};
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

    /// Keeps the icon for when kino is closed. Only the packaged app has a file and preferences of
    /// its own to write to.
    pub(super) fn keep_app_icon(icon: AppIcon) {
        let bundle = NSBundle::mainBundle();
        let Some(id) = bundle.bundleIdentifier() else {
            return;
        };
        let saved = NSUserDefaults::standardUserDefaults();
        let changed = save_dock_icon(&saved, icon);
        // An update puts a new app file in place, without the icon. With the default pick, an icon
        // the person gave the app in Finder stays.
        let app = PathBuf::from(bundle.bundlePath().to_string());
        if changed || (icon != AppIcon::Countdown && !has_file_icon(&app)) {
            set_file_icon(&app, icon);
        }
        if changed {
            // The plug-in is another program: it reads what macOS has, not what kino still holds.
            saved.synchronize();
            let name = NSString::from_str(&format!("{id}.app-icon"));
            let center = NSDistributedNotificationCenter::defaultCenter();
            // SAFETY: a plain name with no object, which any program may post.
            unsafe { center.postNotificationName_object(&name, None) };
        }
    }

    /// Whether the app file has an icon of its own, the way Finder's Get Info window sets it.
    pub(super) fn has_file_icon(app: &Path) -> bool {
        app.join("Icon\r").exists()
    }

    /// Gives the app file the icon, or takes it off for the default one. It goes beside the signed
    /// `Contents`, so the signature and the notarization stay valid. Where kino may not write (a
    /// disk image), the file keeps the icon it has.
    pub(super) fn set_file_icon(app: &Path, icon: AppIcon) -> bool {
        let picture = match icon {
            AppIcon::Countdown => None,
            other => match dock_picture(other) {
                Some(picture) => Some(picture),
                None => return false,
            },
        };
        NSWorkspace::sharedWorkspace().setIcon_forFile_options(
            picture.as_deref(),
            &NSString::from_str(&app.to_string_lossy()),
            NSWorkspaceIconCreationOptions::empty(),
        )
    }

    /// Whether the saved name of the icon changed.
    pub(super) fn save_dock_icon(saved: &NSUserDefaults, icon: AppIcon) -> bool {
        let key = NSString::from_str("AppIcon");
        let name = NSString::from_str(icon.id());
        let same = match saved.stringForKey(&key) {
            Some(before) => before == name,
            None => icon == AppIcon::Countdown,
        };
        if same {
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
    fn the_app_file_gets_the_picked_icon_and_loses_it_for_the_default() {
        let app = std::env::temp_dir().join(format!("kino-icon-{}.app", std::process::id()));
        std::fs::create_dir_all(app.join("Contents")).unwrap();
        assert!(!macos::has_file_icon(&app));
        assert!(macos::set_file_icon(&app, AppIcon::JumpCut));
        assert!(macos::has_file_icon(&app));
        assert!(macos::set_file_icon(&app, AppIcon::Countdown));
        assert!(!macos::has_file_icon(&app));
        std::fs::remove_dir_all(&app).unwrap();
    }

    #[test]
    fn the_dock_plug_in_reads_the_icon_kino_saves() {
        let suite = NSString::from_str(&format!("org.kino.test.dock-{}", std::process::id()));
        let saved = NSUserDefaults::initWithSuiteName(NSUserDefaults::alloc(), Some(&suite))
            .expect("preferences of the test");
        assert!(!macos::save_dock_icon(&saved, AppIcon::Countdown));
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
