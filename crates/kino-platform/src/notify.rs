//! macOS system notifications: a request (kino has a question for the person), a saved video,
//! an error (a video that did not save) and quiet (an agent finished while kino was in the
//! background). Each can carry a picture, up to four answer buttons and a text reply; what the
//! person clicked comes back through `on_notification_answer`, with the poster's own `source`
//! text, so an answer always names the question it is for.
//!
//! Only a request makes a sound. Nothing is posted until the person allowed notifications, while
//! kino is the front app, when kino runs outside an app bundle (macOS refuses those) or when
//! `KINO_NO_OUTSIDE=1`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

/// The most answer buttons one notification shows (macOS shows two and folds the rest).
pub const MAX_NOTIFY_BUTTONS: usize = 4;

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

/// The four kinds that pop up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotifyKind {
    Request,
    Saved,
    Error,
    Quiet,
}

impl NotifyKind {
    fn word(self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Saved => "saved",
            Self::Error => "error",
            Self::Quiet => "quiet",
        }
    }
}

/// One answer button.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NotifyButton {
    /// Comes back in `NotifyAction::Button`.
    pub id: String,
    pub title: String,
    /// macOS asks for the password or a fingerprint first when the Mac is locked.
    pub needs_unlock: bool,
    /// Brings kino to the front, as a click on the notification does.
    pub opens_app: bool,
}

/// The text field of a notification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotifyReply {
    /// The button that opens the field.
    pub title: String,
    /// The gray words in the empty field.
    pub placeholder: String,
}

/// One notification to post.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    pub kind: NotifyKind,
    /// A newer notification with this tag replaces the older one (`notification_tag`).
    pub tag: String,
    pub title: String,
    pub body: String,
    /// The caller's own words for what this is about, handed back with the answer.
    pub source: String,
    /// At most `MAX_NOTIFY_BUTTONS`; the rest are dropped.
    pub buttons: Vec<NotifyButton>,
    pub reply: Option<NotifyReply>,
    /// A JPEG or PNG. macOS gets a copy, so the file stays where it is.
    pub picture: Option<PathBuf>,
}

/// What the person did with a notification. Closing one is not an answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotifyAction {
    /// A click on the notification itself.
    Open,
    /// The `NotifyButton::id` that was clicked.
    Button(String),
    /// The words typed in the text field.
    Reply(String),
}

/// An answer, with the `Notification::source` it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotifyAnswer {
    pub source: String,
    pub action: NotifyAction,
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
/// `about` names one thing in one project ("p1/C2"), so two projects never share a tag.
pub fn notification_tag(kind: NotifyKind, about: &str) -> String {
    format!("kino-{}-{about}", kind.word())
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

/// Sends every answer to `told`, for the life of the app. Call once, before the first window
/// opens: a click that starts kino is handed over as soon as this is set. `told` runs on the
/// main thread, so it only passes the answer on.
pub fn on_notification_answer(told: impl Fn(NotifyAnswer) + Send + Sync + 'static) {
    #[cfg(target_os = "macos")]
    macos::listen(told);
    #[cfg(not(target_os = "macos"))]
    let _ = told;
}

/// True while kino is the front app: the person sees the question there, so nothing pops up.
/// Safe on any thread.
pub fn kino_is_front() -> bool {
    #[cfg(target_os = "macos")]
    {
        objc2_app_kit::NSRunningApplication::currentApplication().isActive()
    }
    #[cfg(not(target_os = "macos"))]
    false
}

/// True when a notification posted now would show: the person allowed them and kino is not in
/// front. Ask this before work that is only for a notification, such as its picture.
pub fn can_notify() -> bool {
    notification_permission() == NotifyPermission::Allowed && !kino_is_front()
}

/// Posts a notification when `can_notify`. Safe on any thread; it copies the picture, so call
/// it off the main thread when there is one.
pub fn post_notification(mut notification: Notification) {
    if !can_notify() {
        return;
    }
    notification.buttons.truncate(MAX_NOTIFY_BUTTONS);
    #[cfg(target_os = "macos")]
    macos::post(&notification);
}

/// Takes shown notifications away by tag: their question was answered somewhere else.
pub fn withdraw_notifications(tags: &[String]) {
    if tags.is_empty() || notification_permission() != NotifyPermission::Allowed {
        return;
    }
    #[cfg(target_os = "macos")]
    macos::withdraw(tags);
}

#[cfg(target_os = "macos")]
mod macos {
    use std::collections::VecDeque;
    use std::path::{Path, PathBuf};
    use std::ptr::NonNull;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Mutex, OnceLock};

    use block2::{DynBlock, RcBlock};
    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{AnyThread, DefinedClass, define_class, msg_send};
    use objc2_foundation::{NSArray, NSBundle, NSDictionary, NSError, NSSet, NSString, NSURL};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent,
        UNNotification, UNNotificationAction, UNNotificationActionOptions,
        UNNotificationAttachment, UNNotificationCategory, UNNotificationCategoryOptions,
        UNNotificationDefaultActionIdentifier, UNNotificationDismissActionIdentifier,
        UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
        UNNotificationSettings, UNNotificationSound, UNTextInputNotificationAction,
        UNTextInputNotificationResponse, UNUserNotificationCenter,
        UNUserNotificationCenterDelegate,
    };

    use super::{
        Notification, NotifyAction, NotifyAnswer, NotifyButton, NotifyKind, NotifyPermission,
        NotifyReply, store,
    };

    /// The `userInfo` key the notification's source travels under; macOS keeps it with the
    /// notification, so an answer still names its question after kino was restarted.
    const SOURCE_KEY: &str = "kinoSource";
    /// The identifier of the text field's action.
    const REPLY_ID: &str = "kino.reply";
    /// The most button sets kept registered, oldest forgotten first.
    const MAX_CATEGORIES: usize = 32;

    /// macOS throws when an unbundled program asks for the notification center.
    fn center() -> Option<Retained<UNUserNotificationCenter>> {
        if super::DISABLED.load(Ordering::Relaxed)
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

    struct ListenerIvars {
        told: Box<dyn Fn(NotifyAnswer) + Send + Sync>,
    }

    define_class!(
        // SAFETY: NSObject has no subclassing rules, and the class does not implement Drop.
        #[unsafe(super(NSObject))]
        #[name = "KinoNotificationListener"]
        #[ivars = ListenerIvars]
        struct Listener;

        unsafe impl NSObjectProtocol for Listener {}

        unsafe impl UNUserNotificationCenterDelegate for Listener {
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(
                &self,
                _center: &UNUserNotificationCenter,
                _notification: &UNNotification,
                done: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
            ) {
                // kino came to the front after this was posted: the question is on screen.
                done.call((if super::kino_is_front() {
                    UNNotificationPresentationOptions::empty()
                } else {
                    UNNotificationPresentationOptions::Banner
                        | UNNotificationPresentationOptions::List
                        | UNNotificationPresentationOptions::Sound
                },));
            }

            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive(
                &self,
                _center: &UNUserNotificationCenter,
                response: &UNNotificationResponse,
                done: &DynBlock<dyn Fn()>,
            ) {
                if let Some(answer) = read_answer(response) {
                    (self.ivars().told)(answer);
                }
                done.call(());
            }
        }
    );

    impl Listener {
        fn new(told: impl Fn(NotifyAnswer) + Send + Sync + 'static) -> Retained<Self> {
            let this = Self::alloc().set_ivars(ListenerIvars {
                told: Box::new(told),
            });
            // SAFETY: NSObject's init takes no arguments.
            unsafe { msg_send![super(this), init] }
        }
    }

    /// The center keeps only a weak pointer to its delegate, so the listener lives here.
    static LISTENER: OnceLock<Retained<Listener>> = OnceLock::new();

    pub fn listen(told: impl Fn(NotifyAnswer) + Send + Sync + 'static) {
        let Some(center) = center() else { return };
        let listener = LISTENER.get_or_init(|| Listener::new(told));
        center.setDelegate(Some(ProtocolObject::from_ref(&**listener)));
    }

    /// The person's answer; `None` for a closed notification or one kino did not post.
    fn read_answer(response: &UNNotificationResponse) -> Option<NotifyAnswer> {
        let info = response.notification().request().content().userInfo();
        let key = NSString::from_str(SOURCE_KEY);
        let value: Option<Retained<AnyObject>> = info.objectForKey(&key);
        let source = value?.downcast::<NSString>().ok()?.to_string();
        let action = response.actionIdentifier();
        // SAFETY: both are constant strings macOS defines for the life of the process.
        let (open, dismiss) = unsafe {
            (
                UNNotificationDefaultActionIdentifier,
                UNNotificationDismissActionIdentifier,
            )
        };
        let action = if action.isEqualToString(dismiss) {
            return None;
        } else if action.isEqualToString(open) {
            NotifyAction::Open
        } else if let Some(typed) = response.downcast_ref::<UNTextInputNotificationResponse>() {
            NotifyAction::Reply(typed.userText().to_string())
        } else {
            NotifyAction::Button(action.to_string())
        };
        Some(NotifyAnswer { source, action })
    }

    /// One registered set of buttons.
    #[derive(Clone, PartialEq)]
    struct Category {
        buttons: Vec<NotifyButton>,
        reply: Option<NotifyReply>,
    }

    impl Category {
        /// The same buttons always give the same name, also after a restart.
        fn id(&self) -> String {
            let mut id = String::from("kino");
            for button in &self.buttons {
                id.push_str(&format!(
                    "\u{1f}{}\u{1f}{}\u{1f}{}{}",
                    button.id,
                    button.title,
                    u8::from(button.needs_unlock),
                    u8::from(button.opens_app)
                ));
            }
            if let Some(reply) = &self.reply {
                id.push_str(&format!("\u{1f}{}\u{1f}{}", reply.title, reply.placeholder));
            }
            id
        }

        fn native(&self) -> Retained<UNNotificationCategory> {
            let mut actions: Vec<Retained<UNNotificationAction>> = self
                .buttons
                .iter()
                .map(|button| {
                    let mut options = UNNotificationActionOptions::empty();
                    if button.needs_unlock {
                        options |= UNNotificationActionOptions::AuthenticationRequired;
                    }
                    if button.opens_app {
                        options |= UNNotificationActionOptions::Foreground;
                    }
                    UNNotificationAction::actionWithIdentifier_title_options(
                        &NSString::from_str(&button.id),
                        &NSString::from_str(&button.title),
                        options,
                    )
                })
                .collect();
            if let Some(reply) = &self.reply {
                actions.push(Retained::into_super(
                    UNTextInputNotificationAction::actionWithIdentifier_title_options_textInputButtonTitle_textInputPlaceholder(
                        &NSString::from_str(REPLY_ID),
                        &NSString::from_str(&reply.title),
                        UNNotificationActionOptions::empty(),
                        &NSString::from_str("Send"),
                        &NSString::from_str(&reply.placeholder),
                    ),
                ));
            }
            UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
                &NSString::from_str(&self.id()),
                &NSArray::from_retained_slice(&actions),
                &NSArray::new(),
                UNNotificationCategoryOptions::empty(),
            )
        }
    }

    static CATEGORIES: Mutex<VecDeque<Category>> = Mutex::new(VecDeque::new());

    /// Registers this set of buttons next to the ones shown before (macOS takes the whole list
    /// each time) and returns its name.
    fn register(center: &UNUserNotificationCenter, category: Category) -> Retained<NSString> {
        let id = NSString::from_str(&category.id());
        let mut kept = CATEGORIES.lock().unwrap_or_else(|e| e.into_inner());
        if !kept.contains(&category) {
            if kept.len() >= MAX_CATEGORIES {
                kept.pop_front();
            }
            kept.push_back(category);
            let all: Vec<_> = kept.iter().map(Category::native).collect();
            center.setNotificationCategories(&NSSet::from_retained_slice(&all));
        }
        id
    }

    /// A copy of the picture for macOS to take: it moves the file it is given.
    fn picture_copy(picture: &Path) -> Option<PathBuf> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let ending = picture.extension()?.to_str()?;
        let copy = std::env::temp_dir().join(format!(
            "kino-notice-{}-{}.{ending}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::copy(picture, &copy).ok()?;
        Some(copy)
    }

    pub fn post(notification: &Notification) {
        autoreleasepool(|_| post_now(notification));
    }

    fn post_now(notification: &Notification) {
        let Some(center) = center() else { return };
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&notification.title));
        content.setBody(&NSString::from_str(&notification.body));
        if notification.kind == NotifyKind::Request {
            content.setSound(Some(&UNNotificationSound::defaultSound()));
        }
        let info = NSDictionary::from_retained_objects(
            &[&*NSString::from_str(SOURCE_KEY)],
            &[NSString::from_str(&notification.source)],
        );
        // SAFETY: the dictionary holds one string under a string key, both property list types.
        unsafe { content.setUserInfo(info.cast_unchecked()) };
        if !notification.buttons.is_empty() || notification.reply.is_some() {
            content.setCategoryIdentifier(&register(
                &center,
                Category {
                    buttons: notification.buttons.clone(),
                    reply: notification.reply.clone(),
                },
            ));
        }
        let copy = notification.picture.as_deref().and_then(picture_copy);
        if let Some(url) = copy.as_deref().and_then(NSURL::from_file_path) {
            // SAFETY: a file URL and no options.
            let picture = unsafe {
                UNNotificationAttachment::attachmentWithIdentifier_URL_options_error(
                    &NSString::from_str("picture"),
                    &url,
                    None,
                )
            };
            // A picture macOS refuses costs only the picture.
            if let Ok(picture) = picture {
                content.setAttachments(&NSArray::from_retained_slice(&[picture]));
            }
        }
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&notification.tag),
            &content,
            None,
        );
        // Added once macOS has read the buttons registered above, or they would be missing.
        let sender = center.clone();
        let add = RcBlock::new(move |_: NonNull<NSSet<UNNotificationCategory>>| {
            let copy = copy.clone();
            let clean = RcBlock::new(move |_error: *mut NSError| {
                if let Some(copy) = &copy {
                    let _ = std::fs::remove_file(copy);
                }
            });
            sender.addNotificationRequest_withCompletionHandler(&request, Some(&clean));
        });
        center.getNotificationCategoriesWithCompletionHandler(&add);
    }

    pub fn withdraw(tags: &[String]) {
        let Some(center) = center() else { return };
        autoreleasepool(|_| {
            let tags: Vec<_> = tags.iter().map(|tag| NSString::from_str(tag)).collect();
            center
                .removeDeliveredNotificationsWithIdentifiers(&NSArray::from_retained_slice(&tags));
        });
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_allow_asks_for_an_unlocked_mac_and_other_buttons_get_another_name() {
            let button = |id: &str, needs_unlock| NotifyButton {
                id: id.into(),
                title: id.into(),
                needs_unlock,
                opens_app: false,
            };
            let category = Category {
                buttons: vec![button("yes", true), button("no", false)],
                reply: None,
            };
            let native = category.native();
            let options: Vec<_> = native.actions().iter().map(|a| a.options()).collect();
            assert_eq!(
                options,
                [
                    UNNotificationActionOptions::AuthenticationRequired,
                    UNNotificationActionOptions::empty()
                ]
            );
            assert_eq!(native.identifier().to_string(), category.id());
            let unlocked = Category {
                buttons: vec![button("yes", false), button("no", false)],
                reply: None,
            };
            assert_ne!(unlocked.id(), category.id());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_names_the_kind_and_what_it_is_about_and_nothing_posts_before_permission() {
        let tag = notification_tag(NotifyKind::Request, "p1/C2");
        assert_eq!(tag, "kino-request-p1/C2");
        assert_eq!(notification_permission(), NotifyPermission::Unknown);
        assert!(!can_notify());
        post_notification(Notification {
            kind: NotifyKind::Error,
            tag,
            title: "Trailer didn't save".into(),
            body: "Your Mac's disk is full.".into(),
            source: String::new(),
            buttons: Vec::new(),
            reply: None,
            picture: None,
        });
    }
}
