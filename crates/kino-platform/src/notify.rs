//! macOS system notifications (`frontend/dashboard/notify.js`): a request (an agent needs you),
//! an error (a render failed) and quiet (an agent went quiet while kino was in the background).
//! Only a request makes a sound. Nothing is posted until the person allowed notifications, when
//! kino runs outside an app bundle (macOS refuses those) or when `KINO_NO_OUTSIDE=1`.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

/// What the person allowed, as last read from macOS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotifyPermission {
    /// Not read yet.
    Unknown,
    /// macOS has not asked the person yet.
    NotAsked,
    Allowed,
    Denied,
    /// No app bundle (a development build) or outside actions are off.
    Unavailable,
}

/// The three kinds that pop up. A finished render never does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotifyKind {
    Request,
    Error,
    Quiet,
}

impl NotifyKind {
    fn word(self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Error => "error",
            Self::Quiet => "quiet",
        }
    }
}

static PERMISSION: AtomicU8 = AtomicU8::new(0);
static DISABLED: AtomicBool = AtomicBool::new(false);

/// Turns notifications off for this process: offscreen snapshot and drive runs never pop up on
/// the person's screen.
pub fn disable_notifications() {
    DISABLED.store(true, Ordering::Relaxed);
    store(NotifyPermission::Unavailable);
}

fn store(permission: NotifyPermission) {
    let value = match permission {
        NotifyPermission::Unknown => 0,
        NotifyPermission::NotAsked => 1,
        NotifyPermission::Allowed => 2,
        NotifyPermission::Denied => 3,
        NotifyPermission::Unavailable => 4,
    };
    PERMISSION.store(value, Ordering::Relaxed);
}

/// The permission as last read; `refresh_notification_permission` and
/// `request_notifications` update it from macOS.
pub fn notification_permission() -> NotifyPermission {
    match PERMISSION.load(Ordering::Relaxed) {
        1 => NotifyPermission::NotAsked,
        2 => NotifyPermission::Allowed,
        3 => NotifyPermission::Denied,
        4 => NotifyPermission::Unavailable,
        _ => NotifyPermission::Unknown,
    }
}

/// The identifier a notification replaces an older one by, so the same thing never stacks.
pub fn notification_tag(kind: NotifyKind, title: &str) -> String {
    format!("kino-{}-{title}", kind.word())
}

/// Reads the permission from macOS (the answer arrives a moment later).
pub fn refresh_notification_permission() {
    #[cfg(target_os = "macos")]
    macos::refresh();
    #[cfg(not(target_os = "macos"))]
    store(NotifyPermission::Unavailable);
}

/// Asks macOS for permission. It shows its dialog only the first time; after a no, the person
/// changes it in System Settings.
pub fn request_notifications() {
    #[cfg(target_os = "macos")]
    macos::request();
    #[cfg(not(target_os = "macos"))]
    store(NotifyPermission::Unavailable);
}

/// Posts a notification when the person allowed them.
pub fn post_notification(kind: NotifyKind, title: &str, body: &str) {
    if notification_permission() != NotifyPermission::Allowed {
        return;
    }
    #[cfg(target_os = "macos")]
    macos::post(kind, title, body);
    #[cfg(not(target_os = "macos"))]
    let _ = (kind, title, body);
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ptr::NonNull;

    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSBundle, NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent,
        UNNotificationRequest, UNNotificationSettings, UNNotificationSound,
        UNUserNotificationCenter,
    };

    use super::{NotifyKind, NotifyPermission, notification_tag, store};

    /// macOS throws when an unbundled program asks for the notification center.
    fn center() -> Option<objc2::rc::Retained<UNUserNotificationCenter>> {
        if super::DISABLED.load(std::sync::atomic::Ordering::Relaxed)
            || crate::shell::is_outside_blocked()
            || NSBundle::mainBundle().bundleIdentifier().is_none()
        {
            store(NotifyPermission::Unavailable);
            return None;
        }
        Some(UNUserNotificationCenter::currentNotificationCenter())
    }

    pub fn refresh() {
        let Some(center) = center() else { return };
        let block = RcBlock::new(|settings: NonNull<UNNotificationSettings>| {
            // SAFETY: macOS passes a valid settings object for the call.
            let status = unsafe { settings.as_ref() }.authorizationStatus();
            store(match status {
                UNAuthorizationStatus::NotDetermined => NotifyPermission::NotAsked,
                UNAuthorizationStatus::Denied => NotifyPermission::Denied,
                _ => NotifyPermission::Allowed,
            });
        });
        center.getNotificationSettingsWithCompletionHandler(&block);
    }

    pub fn request() {
        let Some(center) = center() else { return };
        let block = RcBlock::new(|granted: Bool, _error: *mut NSError| {
            store(if granted.as_bool() {
                NotifyPermission::Allowed
            } else {
                NotifyPermission::Denied
            });
        });
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &block,
        );
    }

    pub fn post(kind: NotifyKind, title: &str, body: &str) {
        let Some(center) = center() else { return };
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(title));
        content.setBody(&NSString::from_str(body));
        if kind == NotifyKind::Request {
            content.setSound(Some(&UNNotificationSound::defaultSound()));
        }
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&notification_tag(kind, title)),
            &content,
            None,
        );
        center.addNotificationRequest_withCompletionHandler(&request, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_names_the_kind_and_title_and_nothing_posts_before_permission() {
        assert_eq!(
            notification_tag(NotifyKind::Request, "S2 needs you"),
            "kino-request-S2 needs you"
        );
        assert_eq!(notification_permission(), NotifyPermission::Unknown);
        post_notification(NotifyKind::Error, "R1 render failed", "The render stopped.");
    }
}
