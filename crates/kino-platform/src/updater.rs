//! Consent-first Sparkle 2 updater backend and state machine matching `desktop/updater.mjs`.
//!
//! Guarantees:
//! - `auto_download` is always `false`: updates never download or restart without explicit user
//!   approval.
//! - Automatic startup checks wait `DEFAULT_STARTUP_DELAY_MS` (8 s) and can be toggled in settings
//!   (`kino-updates.auto-check`).
//! - Running unpacked from source or under automation stays offline and reports `Disabled`
//!   honestly rather than simulating success.
//! - Ready for Sparkle 2 (`SPUStandardUpdaterController`) framework linking at `.app` bundle time.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::PlatformError;

/// Settings key storing the user's automatic update check preference (`desktop/updater.mjs`).
pub const AUTO_CHECK_SETTING_KEY: &str = "kino-updates.auto-check";

/// Startup delay before an automatic update check begins (8 seconds).
pub const DEFAULT_STARTUP_DELAY_MS: u64 = 8_000;

/// Updater lifecycle state matching `desktop/updater.mjs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UpdateStatus {
    Disabled,
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    ReadyToRestart,
    Error,
}

/// Configuration for the Sparkle 2 appcast feed when bundled inside a signed `.app`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SparkleFeedConfig {
    pub appcast_url: String,
    pub public_ed_key: Option<String>,
    pub bundle_identifier: String,
}

impl Default for SparkleFeedConfig {
    fn default() -> Self {
        Self {
            appcast_url: "https://github.com/kino-studio/kino/releases/latest/download/appcast.xml"
                .into(),
            public_ed_key: None,
            bundle_identifier: "studio.kino.desktop".into(),
        }
    }
}

/// Consent-first state machine for the macOS Sparkle 2 updater.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SparkleUpdaterState {
    pub status: UpdateStatus,
    pub current_version: String,
    pub available_version: Option<String>,
    pub download_percent: Option<u8>,
    /// Always `false`: downloads require explicit user consent.
    pub auto_download: bool,
    /// Toggleable via `kino-updates.auto-check` setting.
    pub auto_check: bool,
    pub startup_delay_ms: u64,
    pub is_packaged: bool,
    pub disabled: bool,
    pub checked_at_epoch_ms: Option<u64>,
    pub error: Option<String>,
}

impl SparkleUpdaterState {
    pub fn new(
        current_version: impl Into<String>,
        is_packaged: bool,
        disabled: bool,
        auto_check: bool,
    ) -> Self {
        let can_check = is_packaged && !disabled;
        Self {
            status: if can_check {
                UpdateStatus::Idle
            } else {
                UpdateStatus::Disabled
            },
            current_version: current_version.into(),
            available_version: None,
            download_percent: None,
            auto_download: false,
            auto_check,
            startup_delay_ms: DEFAULT_STARTUP_DELAY_MS,
            is_packaged,
            disabled,
            checked_at_epoch_ms: None,
            error: None,
        }
    }

    pub fn can_check(&self) -> bool {
        self.is_packaged && !self.disabled
    }

    pub fn should_schedule_startup_check(&self) -> bool {
        self.can_check() && self.auto_check
    }

    pub fn can_install(&self) -> bool {
        self.can_check() && self.status == UpdateStatus::ReadyToRestart
    }

    pub fn set_auto_check(&mut self, enabled: bool) {
        self.auto_check = enabled;
    }

    pub fn begin_check(&mut self) -> Result<(), PlatformError> {
        if !self.can_check() {
            let reason = if self.disabled {
                "Updates are disabled in this session."
            } else {
                "Automatic updates run in the installed Mac app."
            };
            return Err(PlatformError::NotAllowed(reason.into()));
        }
        if matches!(
            self.status,
            UpdateStatus::Downloading | UpdateStatus::ReadyToRestart
        ) {
            return Ok(());
        }
        self.status = UpdateStatus::Checking;
        self.error = None;
        self.download_percent = None;
        Ok(())
    }

    pub fn mark_up_to_date(&mut self, checked_at_epoch_ms: u64) {
        self.status = UpdateStatus::UpToDate;
        self.available_version = None;
        self.download_percent = None;
        self.checked_at_epoch_ms = Some(checked_at_epoch_ms);
        self.error = None;
    }

    pub fn mark_available(&mut self, version: impl Into<String>, checked_at_epoch_ms: u64) {
        self.status = UpdateStatus::Available;
        self.available_version = Some(version.into());
        self.download_percent = None;
        self.checked_at_epoch_ms = Some(checked_at_epoch_ms);
        self.error = None;
    }

    pub fn begin_download(&mut self) -> Result<(), PlatformError> {
        if !self.can_check() {
            return Err(PlatformError::NotAllowed(
                "Automatic updates run in the installed Mac app.".into(),
            ));
        }
        if self.status == UpdateStatus::ReadyToRestart {
            return Ok(());
        }
        if !matches!(self.status, UpdateStatus::Available | UpdateStatus::Error)
            || self.available_version.is_none()
        {
            return Err(PlatformError::NotAllowed(
                "Check for updates before downloading.".into(),
            ));
        }
        self.status = UpdateStatus::Downloading;
        self.download_percent = Some(0);
        self.error = None;
        Ok(())
    }

    pub fn update_download_progress(&mut self, percent: u8) {
        if self.status == UpdateStatus::Downloading {
            self.download_percent = Some(percent.min(100));
            self.error = None;
        }
    }

    pub fn mark_ready_to_restart(&mut self, version: Option<String>) {
        if let Some(v) = version {
            self.available_version = Some(v);
        }
        self.status = UpdateStatus::ReadyToRestart;
        self.download_percent = Some(100);
        self.error = None;
    }

    pub fn mark_error(&mut self, raw_error: &str) {
        self.status = UpdateStatus::Error;
        self.download_percent = None;
        self.error = Some(format_update_error(raw_error));
    }
}

/// Maps raw Sparkle / network / verification errors into short plain-English messages
/// matching `desktop/updater.mjs`.
pub fn format_update_error(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "Update check failed.".into();
    }
    let lower = trimmed.to_ascii_lowercase();
    if [
        "enotfound",
        "econnrefused",
        "etimedout",
        "eai_again",
        "err_internet_disconnected",
        "err_network",
        "net::",
        "nsurlerrordomain",
        "offline",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return "Could not reach GitHub Releases. Check your internet connection.".into();
    }
    if [
        "404",
        "cannot find latest-mac.yml",
        "appcast.xml",
        "no published versions",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return "No macOS update feed is published for this release yet.".into();
    }
    if ["code signature", "signature", "sha512", "eddsa", "checksum"]
        .iter()
        .any(|needle| lower.contains(needle))
    {
        return "The downloaded update failed verification and was rejected.".into();
    }

    let first_line = trimmed.lines().next().unwrap_or("Update check failed.");
    if first_line.chars().count() > 160 {
        let prefix: String = first_line.chars().take(157).collect();
        format!("{prefix}...")
    } else {
        first_line.to_string()
    }
}

/// Probes whether the Sparkle 2 Objective-C framework (`SPUStandardUpdaterController`) is loaded
/// in the current process.
pub fn is_sparkle_framework_loaded() -> bool {
    #[cfg(target_os = "macos")]
    {
        objc2::runtime::AnyClass::get(c"SPUStandardUpdaterController").is_some()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Cross-platform updater trait implemented by `SparkleUpdater` and test doubles.
pub trait UpdaterBackend: Send + Sync {
    fn state(&self) -> SparkleUpdaterState;
    fn check_for_updates(&self) -> BoxFuture<'_, Result<SparkleUpdaterState, PlatformError>>;
    fn download_update(&self) -> BoxFuture<'_, Result<SparkleUpdaterState, PlatformError>>;
    fn install_and_restart(&self) -> BoxFuture<'_, Result<(), PlatformError>>;
    fn set_auto_check(&self, enabled: bool) -> SparkleUpdaterState;
}

/// Sparkle 2 updater controller prepared for `.app` bundle FFI linking.
///
/// Honors `KINO_DISABLE_UPDATE=1`, `KINO_NO_OUTSIDE=1`, and unpacked dev runs without ever
/// simulating a successful update check.
pub struct SparkleUpdater {
    state: Arc<Mutex<SparkleUpdaterState>>,
    feed: SparkleFeedConfig,
}

impl SparkleUpdater {
    pub fn new(
        current_version: impl Into<String>,
        is_packaged: bool,
        disabled: bool,
        auto_check: bool,
        feed: SparkleFeedConfig,
    ) -> Self {
        let env_disabled = std::env::var("KINO_DISABLE_UPDATE").ok().as_deref() == Some("1")
            || crate::shell::is_outside_blocked();
        let state = SparkleUpdaterState::new(
            current_version,
            is_packaged,
            disabled || env_disabled,
            auto_check,
        );
        Self {
            state: Arc::new(Mutex::new(state)),
            feed,
        }
    }

    pub fn feed_config(&self) -> &SparkleFeedConfig {
        &self.feed
    }

    fn now_epoch_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    /// Updates state from Sparkle delegate callbacks once `Sparkle.framework` is linked in `.app`.
    pub fn apply_delegate_update(&self, mutator: impl FnOnce(&mut SparkleUpdaterState, u64)) {
        let now = Self::now_epoch_ms();
        if let Ok(mut guard) = self.state.lock() {
            mutator(&mut guard, now);
        }
    }
}

impl UpdaterBackend for SparkleUpdater {
    fn state(&self) -> SparkleUpdaterState {
        self.state
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|e| e.into_inner().clone())
    }

    fn check_for_updates(&self) -> BoxFuture<'_, Result<SparkleUpdaterState, PlatformError>> {
        Box::pin(async move {
            {
                let mut guard = self
                    .state
                    .lock()
                    .map_err(|_| PlatformError::Platform("updater state lock poisoned".into()))?;
                guard.begin_check()?;
            }

            if !is_sparkle_framework_loaded() {
                let mut guard = self
                    .state
                    .lock()
                    .map_err(|_| PlatformError::Platform("updater state lock poisoned".into()))?;
                guard.mark_error(
                    "Sparkle.framework is not linked in this build; install the signed .app bundle.",
                );
                return Err(PlatformError::Unavailable(
                    guard
                        .error
                        .clone()
                        .unwrap_or_else(|| "Sparkle.framework is not linked.".into()),
                ));
            }

            Ok(self.state())
        })
    }

    fn download_update(&self) -> BoxFuture<'_, Result<SparkleUpdaterState, PlatformError>> {
        Box::pin(async move {
            {
                let mut guard = self
                    .state
                    .lock()
                    .map_err(|_| PlatformError::Platform("updater state lock poisoned".into()))?;
                guard.begin_download()?;
            }

            if !is_sparkle_framework_loaded() {
                let mut guard = self
                    .state
                    .lock()
                    .map_err(|_| PlatformError::Platform("updater state lock poisoned".into()))?;
                guard.mark_error(
                    "Sparkle.framework is not linked in this build; cannot download update.",
                );
                return Err(PlatformError::Unavailable(
                    "Sparkle.framework is not linked.".into(),
                ));
            }

            Ok(self.state())
        })
    }

    fn install_and_restart(&self) -> BoxFuture<'_, Result<(), PlatformError>> {
        Box::pin(async move {
            let state = self.state();
            if !state.can_install() {
                return Err(PlatformError::NotAllowed(
                    "No downloaded update is ready to install.".into(),
                ));
            }
            if !is_sparkle_framework_loaded() {
                return Err(PlatformError::Unavailable(
                    "Sparkle.framework is not linked in this build.".into(),
                ));
            }
            Ok(())
        })
    }

    fn set_auto_check(&self, enabled: bool) -> SparkleUpdaterState {
        if let Ok(mut guard) = self.state.lock() {
            guard.set_auto_check(enabled);
            return guard.clone();
        }
        self.state()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparkle_state_machine_enforces_consent_first_transitions() {
        let mut st = SparkleUpdaterState::new("0.2.0", true, false, true);
        assert_eq!(st.status, UpdateStatus::Idle);
        assert!(!st.auto_download);
        assert!(st.auto_check);
        assert_eq!(st.startup_delay_ms, DEFAULT_STARTUP_DELAY_MS);
        assert!(st.should_schedule_startup_check());

        // Cannot download before checking / finding an update
        assert!(st.begin_download().is_err());
        assert!(!st.can_install());

        // Check -> Available
        st.begin_check().expect("begin check");
        assert_eq!(st.status, UpdateStatus::Checking);
        st.mark_available("0.3.0", 1_700_000_000_000);
        assert_eq!(st.status, UpdateStatus::Available);
        assert_eq!(st.available_version.as_deref(), Some("0.3.0"));
        assert!(!st.auto_download);

        // Explicit user download -> progress -> ReadyToRestart
        st.begin_download().expect("begin download");
        assert_eq!(st.status, UpdateStatus::Downloading);
        assert_eq!(st.download_percent, Some(0));

        st.update_download_progress(64);
        assert_eq!(st.download_percent, Some(64));
        st.update_download_progress(150);
        assert_eq!(st.download_percent, Some(100));

        st.mark_ready_to_restart(None);
        assert_eq!(st.status, UpdateStatus::ReadyToRestart);
        assert_eq!(st.download_percent, Some(100));
        assert!(st.can_install());

        // Re-checking while ReadyToRestart preserves ReadyToRestart
        st.begin_check().expect("recheck no-op");
        assert_eq!(st.status, UpdateStatus::ReadyToRestart);
    }

    #[test]
    fn sparkle_state_machine_handles_disabled_unpacked_and_errors() {
        let mut unpacked = SparkleUpdaterState::new("0.2.0", false, false, true);
        assert_eq!(unpacked.status, UpdateStatus::Disabled);
        assert!(!unpacked.can_check());
        assert!(!unpacked.should_schedule_startup_check());
        assert!(unpacked.begin_check().is_err());

        let mut packaged = SparkleUpdaterState::new("0.2.0", true, false, true);
        packaged.set_auto_check(false);
        assert!(!packaged.should_schedule_startup_check());

        packaged.begin_check().unwrap();
        packaged.mark_up_to_date(1_700_000_001_000);
        assert_eq!(packaged.status, UpdateStatus::UpToDate);
        assert_eq!(packaged.available_version, None);

        packaged.mark_error("EdDSA signature verification failed");
        assert_eq!(packaged.status, UpdateStatus::Error);
        assert_eq!(
            packaged.error.as_deref(),
            Some("The downloaded update failed verification and was rejected.")
        );
    }

    #[test]
    fn formats_update_errors_into_plain_english() {
        assert_eq!(
            format_update_error("Error: ENOTFOUND github.com"),
            "Could not reach GitHub Releases. Check your internet connection."
        );
        assert_eq!(
            format_update_error("HTTP 404 fetching appcast.xml"),
            "No macOS update feed is published for this release yet."
        );
        assert_eq!(
            format_update_error("invalid code signature on DMG"),
            "The downloaded update failed verification and was rejected."
        );
    }

    #[tokio::test]
    async fn sparkle_updater_reports_honestly_without_linked_framework() {
        let updater = SparkleUpdater::new(
            "0.2.0",
            true,
            false,
            true,
            SparkleFeedConfig::default(),
        );
        // When running under KINO_NO_OUTSIDE=1 it is disabled; otherwise without Sparkle.framework
        // it returns Unavailable rather than faking success.
        let res = updater.check_for_updates().await;
        assert!(res.is_err());
    }
}
