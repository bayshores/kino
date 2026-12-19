//! Native macOS privacy permission detection, guided prompting, System Settings deep links,
//! and clean app relaunch after toggling permissions that macOS caches per process.
//!
//! Checking core permissions (`ScreenRecording`, `InputMonitoring`, `Accessibility`, `Microphone`,
//! `Notifications`) never pops up an OS dialog. Folder access (`Desktop`, `Documents`, `Downloads`)
//! is only probed when the user explicitly clicks Allow (or for folders already probed in a
//! previous step), so launch never triggers unwanted macOS folder prompts.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::PlatformError;
use crate::notify::{NotifyPermission, notification_permission, refresh_notification_permission};
use crate::shell::{
    ACCESSIBILITY_PRIVACY_URL, FILES_AND_FOLDERS_PRIVACY_URL, INPUT_MONITORING_PRIVACY_URL,
    MICROPHONE_PRIVACY_URL, NOTIFICATIONS_SETTINGS_URL, SCREEN_RECORDING_PRIVACY_URL,
    is_outside_blocked, open_external_url,
};

/// Core macOS privacy permissions kino uses for recording, voice capture, and alerts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionKind {
    ScreenRecording,
    InputMonitoring,
    Accessibility,
    Microphone,
    Notifications,
}

impl PermissionKind {
    pub const ALL: [Self; 5] = [
        Self::ScreenRecording,
        Self::InputMonitoring,
        Self::Accessibility,
        Self::Microphone,
        Self::Notifications,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::ScreenRecording => "screen-recording",
            Self::InputMonitoring => "input-monitoring",
            Self::Accessibility => "accessibility",
            Self::Microphone => "microphone",
            Self::Notifications => "notifications",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::ScreenRecording => "Screen Recording",
            Self::InputMonitoring => "Input Monitoring",
            Self::Accessibility => "Accessibility",
            Self::Microphone => "Microphone",
            Self::Notifications => "Notifications",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::ScreenRecording => "Record displays and windows",
            Self::InputMonitoring => "Capture clicks and shortcuts in recordings",
            Self::Accessibility => "Track the text cursor while typing",
            Self::Microphone => "Record voice and mic audio",
            Self::Notifications => "Alert when an agent finishes or needs you",
        }
    }

    /// True when macOS caches this permission per process and needs a relaunch after enabling.
    pub fn needs_restart_after_grant(self) -> bool {
        matches!(self, Self::ScreenRecording | Self::InputMonitoring)
    }

    /// Deep link directly to this permission's pane in macOS System Settings.
    pub fn settings_url(self) -> &'static str {
        match self {
            Self::ScreenRecording => SCREEN_RECORDING_PRIVACY_URL,
            Self::InputMonitoring => INPUT_MONITORING_PRIVACY_URL,
            Self::Accessibility => ACCESSIBILITY_PRIVACY_URL,
            Self::Microphone => MICROPHONE_PRIVACY_URL,
            Self::Notifications => NOTIFICATIONS_SETTINGS_URL,
        }
    }
}

/// Protected macOS user folders that prompt via TCC the first time an app reads or writes them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FolderKind {
    Desktop,
    Documents,
    Downloads,
}

impl FolderKind {
    pub const ALL: [Self; 3] = [Self::Desktop, Self::Documents, Self::Downloads];

    pub fn id(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Documents => "documents",
            Self::Downloads => "downloads",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "desktop" => Some(Self::Desktop),
            "documents" => Some(Self::Documents),
            "downloads" => Some(Self::Downloads),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Desktop => "Desktop",
            Self::Documents => "Documents",
            Self::Downloads => "Downloads",
        }
    }

    pub fn path(self) -> Option<PathBuf> {
        let home = std::env::var_os("HOME")?;
        Some(PathBuf::from(home).join(self.label()))
    }
}

/// Live permission state reported by the OS.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionStatus {
    Allowed,
    #[default]
    NotAsked,
    Denied,
    /// Cannot be requested in this run (for example, Notifications in an unbundled dev binary).
    Unavailable,
    /// Not gated by the OS (Windows and Linux).
    NotRequired,
}

impl PermissionStatus {
    pub fn is_ready(self) -> bool {
        matches!(self, Self::Allowed | Self::NotRequired)
    }

    pub fn is_actionable(self) -> bool {
        matches!(self, Self::NotAsked | Self::Denied)
    }
}

/// Live folder access state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FolderStatus {
    /// Not probed yet, so kino has not triggered a macOS folder dialog for it.
    #[default]
    NotChecked,
    Allowed,
    Denied,
    Missing,
    NotRequired,
}

impl FolderStatus {
    pub fn is_ready(self) -> bool {
        matches!(self, Self::Allowed | Self::NotRequired)
    }
}

/// Snapshot of every macOS permission kino uses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MacPermissionsSnapshot {
    pub screen_recording: PermissionStatus,
    pub input_monitoring: PermissionStatus,
    pub accessibility: PermissionStatus,
    pub microphone: PermissionStatus,
    pub notifications: PermissionStatus,
    pub desktop: FolderStatus,
    pub documents: FolderStatus,
    pub downloads: FolderStatus,
}

impl Default for MacPermissionsSnapshot {
    fn default() -> Self {
        Self::not_required()
    }
}

impl MacPermissionsSnapshot {
    /// Default snapshot used on non-macOS systems and headless tests.
    pub fn not_required() -> Self {
        Self {
            screen_recording: PermissionStatus::NotRequired,
            input_monitoring: PermissionStatus::NotRequired,
            accessibility: PermissionStatus::NotRequired,
            microphone: PermissionStatus::NotRequired,
            notifications: PermissionStatus::NotRequired,
            desktop: FolderStatus::NotRequired,
            documents: FolderStatus::NotRequired,
            downloads: FolderStatus::NotRequired,
        }
    }

    pub fn status(&self, kind: PermissionKind) -> PermissionStatus {
        match kind {
            PermissionKind::ScreenRecording => self.screen_recording,
            PermissionKind::InputMonitoring => self.input_monitoring,
            PermissionKind::Accessibility => self.accessibility,
            PermissionKind::Microphone => self.microphone,
            PermissionKind::Notifications => self.notifications,
        }
    }

    pub fn set_status(&mut self, kind: PermissionKind, status: PermissionStatus) {
        match kind {
            PermissionKind::ScreenRecording => self.screen_recording = status,
            PermissionKind::InputMonitoring => self.input_monitoring = status,
            PermissionKind::Accessibility => self.accessibility = status,
            PermissionKind::Microphone => self.microphone = status,
            PermissionKind::Notifications => self.notifications = status,
        }
    }

    pub fn folder_status(&self, folder: FolderKind) -> FolderStatus {
        match folder {
            FolderKind::Desktop => self.desktop,
            FolderKind::Documents => self.documents,
            FolderKind::Downloads => self.downloads,
        }
    }

    pub fn set_folder_status(&mut self, folder: FolderKind, status: FolderStatus) {
        match folder {
            FolderKind::Desktop => self.desktop = status,
            FolderKind::Documents => self.documents = status,
            FolderKind::Downloads => self.downloads = status,
        }
    }

    /// Number of actionable core permissions (excludes `Unavailable` and `NotRequired`).
    pub fn core_total_count(&self) -> usize {
        PermissionKind::ALL
            .into_iter()
            .filter(|&k| {
                !matches!(
                    self.status(k),
                    PermissionStatus::Unavailable | PermissionStatus::NotRequired
                )
            })
            .count()
    }

    /// Number of core permissions currently granted.
    pub fn core_allowed_count(&self) -> usize {
        PermissionKind::ALL
            .into_iter()
            .filter(|&k| self.status(k) == PermissionStatus::Allowed)
            .count()
    }

    /// True when at least one core permission is still missing (`NotAsked` or `Denied`).
    pub fn has_missing_core(&self) -> bool {
        PermissionKind::ALL
            .into_iter()
            .any(|k| self.status(k).is_actionable())
    }

    /// True when every actionable core permission is allowed.
    pub fn all_core_ready(&self) -> bool {
        !self.has_missing_core()
    }
}

/// Reads current macOS permissions silently (never triggers an OS prompt).
///
/// Folders listed in `already_checked_folders` are re-verified via `read_dir` (safe because macOS
/// has already recorded an Allow or Deny decision for them); all other folders stay `NotChecked`.
pub fn check_permissions(already_checked_folders: &[FolderKind]) -> MacPermissionsSnapshot {
    #[cfg(target_os = "macos")]
    {
        if is_outside_blocked() {
            return MacPermissionsSnapshot::not_required();
        }
        macos::check(already_checked_folders)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = already_checked_folders;
        MacPermissionsSnapshot::not_required()
    }
}

/// Requests a core permission (or opens its exact System Settings pane if macOS requires the
/// user to flip a toggle there). Never runs when `KINO_NO_OUTSIDE=1`.
pub fn request_permission(kind: PermissionKind) -> Result<PermissionStatus, PlatformError> {
    if is_outside_blocked() {
        return Err(PlatformError::NotAllowed(
            "external permission prompts are disabled (KINO_NO_OUTSIDE=1)".to_string(),
        ));
    }
    #[cfg(target_os = "macos")]
    {
        macos::request(kind)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = kind;
        Ok(PermissionStatus::NotRequired)
    }
}

/// Opens the exact macOS System Settings pane for `kind`.
pub fn open_permission_settings(kind: PermissionKind) -> Result<(), PlatformError> {
    open_external_url(kind.settings_url())
}

/// Opens macOS System Settings > Privacy & Security > Files and Folders.
pub fn open_folder_settings() -> Result<(), PlatformError> {
    open_external_url(FILES_AND_FOLDERS_PRIVACY_URL)
}

/// Probes `folder` via `read_dir`. On macOS this triggers the native folder permission dialog
/// the first time and returns `Allowed` or `Denied` once the user responds.
///
/// Run this on a background thread from the UI so the app stays responsive while the dialog is up.
pub fn request_folder_access(folder: FolderKind) -> Result<FolderStatus, PlatformError> {
    if is_outside_blocked() {
        return Err(PlatformError::NotAllowed(
            "external folder probes are disabled (KINO_NO_OUTSIDE=1)".to_string(),
        ));
    }
    #[cfg(target_os = "macos")]
    {
        Ok(probe_folder(folder))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = folder;
        Ok(FolderStatus::NotRequired)
    }
}

/// Result of querying a fresh `kino-recorder` subprocess for macOS TCC state.
///
/// CoreGraphics caches `CGPreflightScreenCaptureAccess` and `CGPreflightListenEventAccess` for
/// the lifetime of a process; spawning the bundled helper reads the live decision straight from
/// `tccd` so kino can detect when the user flips a toggle in System Settings before restarting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FreshTccProbe {
    pub screen_recording: bool,
    pub input_monitoring: bool,
    pub accessibility: bool,
}

/// Runs the bundled `kino-recorder` helper once to read live TCC status without triggering any
/// OS prompt. Call on a background thread. Returns `None` outside macOS or when unavailable.
pub fn probe_tcc_fresh() -> Option<FreshTccProbe> {
    if is_outside_blocked() {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        let helper = crate::helpers::HelperDiscovery::for_current_process(None)
            .resolve(crate::helpers::HelperKind::Recorder)?;
        let output = std::process::Command::new(&helper)
            .args(["call", "permissions", "{}"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let parsed: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
        Some(FreshTccProbe {
            screen_recording: parsed
                .get("screen")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            input_monitoring: parsed
                .get("inputMonitoring")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            accessibility: parsed
                .get("accessibility")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Brings kino to the front after the user completes a toggle in System Settings.
pub fn bring_app_to_front() {
    if is_outside_blocked() {
        return;
    }
    #[cfg(target_os = "macos")]
    macos::activate_app();
}

/// Reveals the running `kino.app` bundle in Finder so the user can drag it into System Settings
/// if macOS did not add it automatically.
pub fn reveal_running_app() -> Result<(), PlatformError> {
    if is_outside_blocked() {
        return Err(PlatformError::NotAllowed(
            "reveal is disabled (KINO_NO_OUTSIDE=1)".to_string(),
        ));
    }
    let Some(bundle) = crate::running_app_bundle() else {
        return Err(PlatformError::Unavailable(
            "Reveal is only available from the installed kino.app bundle.".to_string(),
        ));
    };
    crate::shell::reveal_in_finder(&bundle)
}

/// Spawns a tiny detached relaunch helper for the running `.app` bundle. The caller should quit
/// the current process immediately after this returns `Ok(())`.
pub fn relaunch_current_app() -> Result<(), PlatformError> {
    if is_outside_blocked() {
        return Err(PlatformError::NotAllowed(
            "relaunch is disabled (KINO_NO_OUTSIDE=1)".to_string(),
        ));
    }
    #[cfg(target_os = "macos")]
    {
        let Some(bundle) = crate::running_app_bundle() else {
            return Err(PlatformError::Unavailable(
                "Relaunch is only available from the installed kino.app bundle.".to_string(),
            ));
        };
        std::process::Command::new("/bin/sh")
            .args(["-c", r#"sleep 0.4; /usr/bin/open -n "$1""#, "_"])
            .arg(&bundle)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(PlatformError::Unavailable(
            "Relaunch is only supported on macOS.".to_string(),
        ))
    }
}

#[cfg(target_os = "macos")]
fn probe_folder(folder: FolderKind) -> FolderStatus {
    let Some(path) = folder.path() else {
        return FolderStatus::Missing;
    };
    if !path.exists() {
        return FolderStatus::Missing;
    }
    match std::fs::read_dir(&path) {
        Ok(_) => FolderStatus::Allowed,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => FolderStatus::Missing,
        Err(_) => FolderStatus::Denied,
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::c_void;

    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, Bool};
    use objc2_foundation::NSString;

    use super::{
        FolderKind, FolderStatus, MacPermissionsSnapshot, NotifyPermission, PermissionKind,
        PermissionStatus, notification_permission, open_permission_settings, probe_folder,
        refresh_notification_permission,
    };
    use crate::PlatformError;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
        fn CGRequestScreenCaptureAccess() -> bool;
        fn CGPreflightListenEventAccess() -> bool;
        fn CGRequestListenEventAccess() -> bool;
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> bool;
        fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
        static kAXTrustedCheckOptionPrompt: *const c_void;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFBooleanTrue: *const c_void;
        fn CFDictionaryCreate(
            allocator: *const c_void,
            keys: *const *const c_void,
            values: *const *const c_void,
            num_values: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> *const c_void;
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {
        static AVMediaTypeAudio: &'static NSString;
    }

    fn microphone_status() -> PermissionStatus {
        let Some(cls) = AnyClass::get(c"AVCaptureDevice") else {
            return PermissionStatus::Unavailable;
        };
        // AVAuthorizationStatus: 0 = NotDetermined, 1 = Restricted, 2 = Denied, 3 = Authorized.
        let status: isize =
            unsafe { msg_send![cls, authorizationStatusForMediaType: AVMediaTypeAudio] };
        match status {
            3 => PermissionStatus::Allowed,
            1 | 2 => PermissionStatus::Denied,
            _ => PermissionStatus::NotAsked,
        }
    }

    fn request_microphone() {
        let Some(cls) = AnyClass::get(c"AVCaptureDevice") else {
            return;
        };
        let block = RcBlock::new(|_granted: Bool| {});
        unsafe {
            let _: () = msg_send![
                cls,
                requestAccessForMediaType: AVMediaTypeAudio,
                completionHandler: &*block
            ];
        }
    }

    fn prompt_accessibility() -> bool {
        unsafe {
            let keys = [kAXTrustedCheckOptionPrompt];
            let values = [kCFBooleanTrue];
            let dict = CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                1,
                std::ptr::null(),
                std::ptr::null(),
            );
            let trusted = AXIsProcessTrustedWithOptions(dict);
            if !dict.is_null() {
                CFRelease(dict);
            }
            trusted
        }
    }

    fn notify_status() -> PermissionStatus {
        match notification_permission() {
            NotifyPermission::Unknown => {
                refresh_notification_permission();
                PermissionStatus::NotAsked
            }
            NotifyPermission::NotAsked => PermissionStatus::NotAsked,
            NotifyPermission::Allowed => PermissionStatus::Allowed,
            NotifyPermission::Denied => PermissionStatus::Denied,
            NotifyPermission::Unavailable => PermissionStatus::Unavailable,
        }
    }

    pub fn activate_app() {
        let Some(cls) = AnyClass::get(c"NSApplication") else {
            return;
        };
        unsafe {
            let app: *mut objc2::runtime::AnyObject = msg_send![cls, sharedApplication];
            if !app.is_null() {
                let _: () = msg_send![app, activateIgnoringOtherApps: Bool::YES];
            }
        }
    }

    pub fn check(already_checked_folders: &[FolderKind]) -> MacPermissionsSnapshot {
        let screen = unsafe { CGPreflightScreenCaptureAccess() };
        let input = unsafe { CGPreflightListenEventAccess() };
        let a11y = unsafe { AXIsProcessTrusted() };

        let folder_for = |kind: FolderKind| -> FolderStatus {
            if already_checked_folders.contains(&kind) {
                probe_folder(kind)
            } else if kind.path().is_some_and(|p| p.exists()) {
                FolderStatus::NotChecked
            } else {
                FolderStatus::Missing
            }
        };

        MacPermissionsSnapshot {
            screen_recording: if screen {
                PermissionStatus::Allowed
            } else {
                PermissionStatus::NotAsked
            },
            input_monitoring: if input {
                PermissionStatus::Allowed
            } else {
                PermissionStatus::NotAsked
            },
            accessibility: if a11y {
                PermissionStatus::Allowed
            } else {
                PermissionStatus::NotAsked
            },
            microphone: microphone_status(),
            notifications: notify_status(),
            desktop: folder_for(FolderKind::Desktop),
            documents: folder_for(FolderKind::Documents),
            downloads: folder_for(FolderKind::Downloads),
        }
    }

    pub fn request(kind: PermissionKind) -> Result<PermissionStatus, PlatformError> {
        match kind {
            PermissionKind::ScreenRecording => {
                let granted =
                    unsafe { CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess() };
                if granted {
                    return Ok(PermissionStatus::Allowed);
                }
                let _ = open_permission_settings(kind);
                Ok(PermissionStatus::NotAsked)
            }
            PermissionKind::InputMonitoring => {
                let granted =
                    unsafe { CGPreflightListenEventAccess() || CGRequestListenEventAccess() };
                if granted {
                    return Ok(PermissionStatus::Allowed);
                }
                let _ = open_permission_settings(kind);
                Ok(PermissionStatus::NotAsked)
            }
            PermissionKind::Accessibility => {
                if unsafe { AXIsProcessTrusted() } || prompt_accessibility() {
                    return Ok(PermissionStatus::Allowed);
                }
                let _ = open_permission_settings(kind);
                Ok(PermissionStatus::NotAsked)
            }
            PermissionKind::Microphone => match microphone_status() {
                PermissionStatus::Allowed => Ok(PermissionStatus::Allowed),
                PermissionStatus::Denied => {
                    let _ = open_permission_settings(kind);
                    Ok(PermissionStatus::Denied)
                }
                PermissionStatus::Unavailable => Ok(PermissionStatus::Unavailable),
                PermissionStatus::NotAsked | PermissionStatus::NotRequired => {
                    request_microphone();
                    Ok(PermissionStatus::NotAsked)
                }
            },
            PermissionKind::Notifications => match notify_status() {
                PermissionStatus::Allowed => Ok(PermissionStatus::Allowed),
                PermissionStatus::Denied => {
                    let _ = open_permission_settings(kind);
                    Ok(PermissionStatus::Denied)
                }
                PermissionStatus::Unavailable => Ok(PermissionStatus::Unavailable),
                PermissionStatus::NotAsked | PermissionStatus::NotRequired => {
                    crate::notify::request_notifications();
                    Ok(PermissionStatus::NotAsked)
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::is_allowed_external_url;

    #[test]
    fn every_permission_settings_url_is_allowlisted() {
        for kind in PermissionKind::ALL {
            assert!(
                is_allowed_external_url(kind.settings_url()),
                "settings url for {:?} should be allowlisted: {}",
                kind,
                kind.settings_url()
            );
        }
        assert!(is_allowed_external_url(FILES_AND_FOLDERS_PRIVACY_URL));
    }

    #[test]
    fn snapshot_counts_only_actionable_core_permissions() {
        let mut snap = MacPermissionsSnapshot {
            screen_recording: PermissionStatus::Allowed,
            input_monitoring: PermissionStatus::NotAsked,
            accessibility: PermissionStatus::Allowed,
            microphone: PermissionStatus::Denied,
            notifications: PermissionStatus::Unavailable,
            desktop: FolderStatus::NotChecked,
            documents: FolderStatus::Allowed,
            downloads: FolderStatus::NotChecked,
        };
        assert_eq!(snap.core_total_count(), 4);
        assert_eq!(snap.core_allowed_count(), 2);
        assert!(snap.has_missing_core());
        assert!(!snap.all_core_ready());

        snap.set_status(PermissionKind::InputMonitoring, PermissionStatus::Allowed);
        snap.set_status(PermissionKind::Microphone, PermissionStatus::Allowed);
        assert_eq!(snap.core_allowed_count(), 4);
        assert!(!snap.has_missing_core());
        assert!(snap.all_core_ready());
    }

    #[test]
    fn folder_ids_round_trip() {
        for kind in FolderKind::ALL {
            assert_eq!(FolderKind::from_id(kind.id()), Some(kind));
        }
        assert_eq!(FolderKind::from_id("other"), None);
    }
}
