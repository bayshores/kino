//! The app's own updater: a consent-first state machine and the backend that drives it.
//!
//! Guarantees:
//! - `auto_download` is always `false`: an update never downloads or restarts the app without
//!   the person asking for it.
//! - The automatic check waits `DEFAULT_STARTUP_DELAY_MS` (8 s) after launch and can be turned
//!   off in Settings.
//! - A build run from source, or with `KINO_DISABLE_UPDATE=1` or `KINO_NO_OUTSIDE=1`, stays
//!   offline and reports `Disabled`; nothing is simulated.
//! - A download replaces the app only after `update_package` has checked its hash and signature.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::PlatformError;
use crate::update_package::{
    BundleVerifier, DEFAULT_FEED_URL, INSTALL_LOG, MacBundleVerifier, UpdateFile, bundle_version,
    download_file, fetch_feed, file_url, install_blocker, is_newer, pick_file, spawn_swap,
    staged_app_in, this_arch, unpack,
};

/// Startup delay before an automatic update check begins (8 seconds).
pub const DEFAULT_STARTUP_DELAY_MS: u64 = 8_000;

/// Where the updater is in its life.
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

/// Consent-first state machine of the updater.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppUpdaterState {
    pub status: UpdateStatus,
    pub current_version: String,
    pub available_version: Option<String>,
    pub download_percent: Option<u8>,
    /// Always `false`: downloads require explicit user consent.
    pub auto_download: bool,
    /// The "Check automatically" switch in Settings.
    pub auto_check: bool,
    pub startup_delay_ms: u64,
    pub is_packaged: bool,
    pub disabled: bool,
    pub checked_at_epoch_ms: Option<u64>,
    pub error: Option<String>,
}

impl AppUpdaterState {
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

/// Turns a raw network or verification error into one short plain-English line.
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
        "error sending request",
        "dns error",
        "offline",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return "Could not reach GitHub Releases. Check your internet connection.".into();
    }
    if ["404", "kino-update.json", "no published versions"]
        .iter()
        .any(|needle| lower.contains(needle))
    {
        return "No macOS update feed is published for this release yet.".into();
    }
    if lower.starts_with("the downloaded update failed verification") {
        return trimmed.lines().next().unwrap_or(trimmed).to_string();
    }
    if ["code signature", "signature", "sha512", "checksum"]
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

/// What the updater needs to know about this app.
#[derive(Clone, Debug)]
pub struct UpdaterConfig {
    pub current_version: String,
    /// The installed `.app` this process runs from; `None` when run from source.
    pub running_app: Option<PathBuf>,
    pub disabled: bool,
    pub auto_check: bool,
    pub feed_url: String,
    /// A folder the updater owns. It holds one update at most and is emptied at every launch.
    pub updates_dir: PathBuf,
}

/// The `.app` bundle this process runs from, or `None` when it runs from a build folder.
pub fn running_app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    let bundled = macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && app.extension()? == "app";
    bundled.then(|| app.to_path_buf())
}

type Listener = Arc<dyn Fn(&AppUpdaterState) + Send + Sync>;

/// Checks the release feed, downloads an update when the person asks, and swaps it in when
/// they restart. Every step reports through [`AppUpdaterState`].
pub struct AppUpdater {
    state: Mutex<AppUpdaterState>,
    config: UpdaterConfig,
    verifier: Arc<dyn BundleVerifier>,
    client: reqwest::Client,
    /// The newer version the last check found, and its file for this Mac.
    offer: Mutex<Option<(String, UpdateFile)>>,
    /// The checked, unpacked app waiting for a restart.
    staged: Mutex<Option<PathBuf>>,
    listener: Mutex<Option<Listener>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl AppUpdater {
    pub fn new(config: UpdaterConfig, verifier: Arc<dyn BundleVerifier>) -> Self {
        let state = AppUpdaterState::new(
            config.current_version.clone(),
            config.running_app.is_some(),
            config.disabled,
            config.auto_check,
        );
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(30))
            .user_agent(format!("kino/{}", config.current_version))
            .build()
            .unwrap_or_default();
        Self {
            state: Mutex::new(state),
            config,
            verifier,
            client,
            offer: Mutex::new(None),
            staged: Mutex::new(None),
            listener: Mutex::new(None),
        }
    }

    /// The updater of the running app. `KINO_DISABLE_UPDATE=1` and `KINO_NO_OUTSIDE=1` turn it
    /// off; `KINO_UPDATE_FEED` points it at another feed (a test release).
    pub fn for_this_app(
        current_version: &str,
        updates_dir: PathBuf,
        disabled: bool,
        auto_check: bool,
    ) -> Self {
        let env_disabled = std::env::var("KINO_DISABLE_UPDATE").ok().as_deref() == Some("1")
            || crate::shell::is_outside_blocked();
        let feed_url = std::env::var("KINO_UPDATE_FEED")
            .ok()
            .filter(|url| !url.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_FEED_URL.to_string());
        Self::new(
            UpdaterConfig {
                current_version: current_version.to_string(),
                running_app: running_app_bundle(),
                disabled: disabled || env_disabled,
                auto_check,
                feed_url,
                updates_dir,
            },
            Arc::new(MacBundleVerifier),
        )
    }

    pub fn state(&self) -> AppUpdaterState {
        lock(&self.state).clone()
    }

    /// Calls `listener` after every change of state (each download percent included).
    pub fn set_listener(&self, listener: impl Fn(&AppUpdaterState) + Send + Sync + 'static) {
        *lock(&self.listener) = Some(Arc::new(listener));
    }

    pub fn set_auto_check(&self, enabled: bool) {
        self.change(|state| state.set_auto_check(enabled));
    }

    /// The checked app waiting for a restart, if a download finished.
    pub fn staged_app(&self) -> Option<PathBuf> {
        lock(&self.staged).clone()
    }

    fn change<R>(&self, apply: impl FnOnce(&mut AppUpdaterState) -> R) -> R {
        let (result, snapshot) = {
            let mut guard = lock(&self.state);
            let result = apply(&mut guard);
            (result, guard.clone())
        };
        let listener = lock(&self.listener).clone();
        if let Some(listener) = listener {
            listener(&snapshot);
        }
        result
    }

    fn fail(&self, raw: &str) -> PlatformError {
        self.change(|state| state.mark_error(raw));
        PlatformError::Unavailable(self.state().error.unwrap_or_else(|| raw.to_string()))
    }

    fn now_epoch_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    /// Call once at launch. An update that was downloaded before the app quit is checked again
    /// and offered for restart; anything else in the updates folder is deleted. Returns why the
    /// last install failed, if it did.
    pub async fn resume_or_clear(&self) -> Option<String> {
        let dir = self.config.updates_dir.clone();
        let failure = fs::read_to_string(dir.join(INSTALL_LOG))
            .ok()
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty());
        if failure.is_none()
            && let Some(running_app) = self.config.running_app.clone()
        {
            let verifier = Arc::clone(&self.verifier);
            let current = self.config.current_version.clone();
            let staging = dir.join("staged");
            let kept = tokio::task::spawn_blocking(move || {
                let app = staged_app_in(&staging)?;
                let version = bundle_version(&app)?;
                let usable = is_newer(&version, &current)
                    && verifier.verify(&app, &running_app, &version).is_ok();
                usable.then_some((version, app))
            })
            .await
            .ok()
            .flatten();
            if let Some((version, app)) = kept {
                *lock(&self.staged) = Some(app);
                self.change(|state| state.mark_ready_to_restart(Some(version)));
                return None;
            }
        }
        let _ = fs::remove_dir_all(&dir);
        failure
    }

    /// Reads the feed and reports `UpToDate` or `Available`. Downloads nothing.
    pub async fn check_for_updates(&self) -> Result<AppUpdaterState, PlatformError> {
        self.change(|state| state.begin_check())?;
        if self.state().status != UpdateStatus::Checking {
            // A download is running or ready: leave it alone.
            return Ok(self.state());
        }
        let feed = match fetch_feed(&self.client, &self.config.feed_url).await {
            Ok(feed) => feed,
            Err(err) => return Err(self.fail(&err)),
        };
        let now = Self::now_epoch_ms();
        if !is_newer(&feed.version, &self.config.current_version) {
            *lock(&self.offer) = None;
            self.change(|state| state.mark_up_to_date(now));
            return Ok(self.state());
        }
        let Some(file) = pick_file(&feed, "macos", this_arch()).cloned() else {
            return Err(self.fail(&format!(
                "kino {} has no build for this Mac yet.",
                feed.version
            )));
        };
        *lock(&self.offer) = Some((feed.version.clone(), file));
        self.change(|state| state.mark_available(feed.version, now));
        Ok(self.state())
    }

    /// Downloads the offered update, checks it and unpacks it. Ends in `ReadyToRestart`.
    pub async fn download_update(&self) -> Result<AppUpdaterState, PlatformError> {
        self.change(|state| state.begin_download())?;
        if self.state().status == UpdateStatus::ReadyToRestart {
            return Ok(self.state());
        }
        match self.fetch_and_stage().await {
            Ok((version, app)) => {
                *lock(&self.staged) = Some(app);
                self.change(|state| state.mark_ready_to_restart(Some(version)));
                Ok(self.state())
            }
            Err(err) => Err(self.fail(&err)),
        }
    }

    async fn fetch_and_stage(&self) -> Result<(String, PathBuf), String> {
        let running_app = self
            .config
            .running_app
            .clone()
            .ok_or("Automatic updates run in the installed Mac app.")?;
        if let Some(blocker) = install_blocker(&running_app) {
            return Err(blocker);
        }
        let (version, file) = lock(&self.offer)
            .clone()
            .ok_or("Check for updates before downloading.")?;
        let url = file_url(&self.config.feed_url, &file)?;

        let dir = self.config.updates_dir.clone();
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).map_err(|e| format!("Could not save the update file: {e}"))?;
        let zip = dir.join(format!("kino-{version}.zip"));
        let on_percent = |percent: u8| self.change(|state| state.update_download_progress(percent));
        download_file(&self.client, &url, &file, &zip, &on_percent).await?;

        let verifier = Arc::clone(&self.verifier);
        let staging = dir.join("staged");
        let expect = version.clone();
        let checked = tokio::task::spawn_blocking(move || {
            let app = unpack(&zip, &staging)?;
            let _ = fs::remove_file(&zip);
            verifier.verify(&app, &running_app, &expect)?;
            Ok::<PathBuf, String>(app)
        })
        .await
        .map_err(|e| format!("Could not unpack the update: {e}"))?;
        match checked {
            Ok(app) => Ok((version, app)),
            Err(err) => {
                let _ = fs::remove_dir_all(&dir);
                Err(err)
            }
        }
    }

    /// Starts the swap that runs once this app has quit. The caller quits the app right after.
    pub fn install_and_restart(&self) -> Result<(), PlatformError> {
        if !self.state().can_install() {
            return Err(PlatformError::NotAllowed(
                "No downloaded update is ready to install.".into(),
            ));
        }
        let (Some(staged), Some(running_app)) =
            (self.staged_app(), self.config.running_app.as_deref())
        else {
            return Err(PlatformError::NotAllowed(
                "No downloaded update is ready to install.".into(),
            ));
        };
        self.start_swap(&staged, running_app)
            .map_err(|err| self.fail(&err))
    }

    fn start_swap(&self, staged: &Path, running_app: &Path) -> Result<(), String> {
        if let Some(blocker) = install_blocker(running_app) {
            return Err(blocker);
        }
        spawn_swap(staged, running_app, &self.config.updates_dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_machine_enforces_consent_first_transitions() {
        let mut st = AppUpdaterState::new("0.2.0", true, false, true);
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
    fn state_machine_handles_disabled_unpacked_and_errors() {
        let mut unpacked = AppUpdaterState::new("0.2.0", false, false, true);
        assert_eq!(unpacked.status, UpdateStatus::Disabled);
        assert!(!unpacked.can_check());
        assert!(!unpacked.should_schedule_startup_check());
        assert!(unpacked.begin_check().is_err());

        let mut packaged = AppUpdaterState::new("0.2.0", true, false, true);
        packaged.set_auto_check(false);
        assert!(!packaged.should_schedule_startup_check());

        packaged.begin_check().unwrap();
        packaged.mark_up_to_date(1_700_000_001_000);
        assert_eq!(packaged.status, UpdateStatus::UpToDate);
        assert_eq!(packaged.available_version, None);

        packaged.mark_error("sha512 checksum mismatch");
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
            format_update_error("HTTP 404 fetching kino-update.json"),
            "No macOS update feed is published for this release yet."
        );
        assert_eq!(
            format_update_error("invalid code signature on DMG"),
            "The downloaded update failed verification and was rejected."
        );
    }

    #[cfg(target_os = "macos")]
    mod download {
        use super::super::*;
        use std::collections::HashMap;
        use std::process::Command;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        struct AcceptAll;
        impl BundleVerifier for AcceptAll {
            fn verify(&self, _: &Path, _: &Path, _: &str) -> Result<(), String> {
                Ok(())
            }
        }

        /// A local server that answers GET with the bytes saved under the path, or 404.
        async fn serve(files: HashMap<String, Vec<u8>>) -> String {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move {
                while let Ok((mut socket, _)) = listener.accept().await {
                    let mut request = vec![0u8; 4096];
                    let read = socket.read(&mut request).await.unwrap_or(0);
                    let text = String::from_utf8_lossy(&request[..read]).into_owned();
                    let path = text.split_whitespace().nth(1).unwrap_or("/");
                    let (status, body) = match files.get(path) {
                        Some(bytes) => ("200 OK", bytes.clone()),
                        None => ("404 Not Found", Vec::new()),
                    };
                    let head = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                    let _ = socket.shutdown().await;
                }
            });
            origin
        }

        fn updater(dir: &Path, feed_url: String) -> AppUpdater {
            AppUpdater::new(
                UpdaterConfig {
                    current_version: "0.2.0".into(),
                    running_app: Some(dir.join("Applications").join("kino.app")),
                    disabled: false,
                    auto_check: true,
                    feed_url,
                    updates_dir: dir.join("updates"),
                },
                Arc::new(AcceptAll),
            )
        }

        #[tokio::test]
        async fn check_then_download_stages_a_verified_app_and_rejects_a_changed_file() {
            let dir = std::env::temp_dir().join(format!("kino-update-test-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            let new_app = dir.join("build").join("kino.app");
            fs::create_dir_all(&new_app).unwrap();
            fs::create_dir_all(dir.join("Applications").join("kino.app")).unwrap();
            fs::create_dir_all(new_app.join("Contents")).unwrap();
            fs::write(
                new_app.join("Contents").join("Info.plist"),
                r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>
                <key>CFBundleShortVersionString</key><string>9.9.9</string></dict></plist>"#,
            )
            .unwrap();
            fs::write(new_app.join("mark"), "new").unwrap();
            let zip_path = dir.join("kino.zip");
            let zipped = Command::new("/usr/bin/ditto")
                .args(["-c", "-k", "--keepParent"])
                .arg(&new_app)
                .arg(&zip_path)
                .status()
                .unwrap();
            assert!(zipped.success());
            let zip = fs::read(&zip_path).unwrap();
            let sha: String = <sha2::Sha512 as sha2::Digest>::digest(&zip)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            let feed = |version: &str, sha512: &str| {
                format!(
                    r#"{{"version":"{version}","files":[{{"os":"macos","arch":"{}","url":"kino.zip","sha512":"{sha512}","size":{}}}]}}"#,
                    this_arch(),
                    zip.len()
                )
                .into_bytes()
            };
            let origin = serve(HashMap::from([
                ("/good/kino-update.json".to_string(), feed("9.9.9", &sha)),
                ("/good/kino.zip".to_string(), zip.clone()),
                (
                    "/bad/kino-update.json".to_string(),
                    feed("9.9.9", &"0".repeat(128)),
                ),
                ("/bad/kino.zip".to_string(), zip.clone()),
                ("/same/kino-update.json".to_string(), feed("0.2.0", &sha)),
            ]))
            .await;

            let good = updater(&dir, format!("{origin}/good/kino-update.json"));
            assert!(
                good.download_update().await.is_err(),
                "no download before a check"
            );
            let found = good.check_for_updates().await.expect("check");
            assert_eq!(found.status, UpdateStatus::Available);
            assert_eq!(found.available_version.as_deref(), Some("9.9.9"));
            assert!(good.staged_app().is_none(), "a check downloads nothing");
            let ready = good.download_update().await.expect("download");
            assert_eq!(ready.status, UpdateStatus::ReadyToRestart);
            let staged = good.staged_app().expect("staged app");
            assert_eq!(fs::read_to_string(staged.join("mark")).unwrap(), "new");
            assert!(!dir.join("updates").join("kino-9.9.9.zip").exists());

            // After a quit and a new launch the finished download is offered again.
            let relaunched = updater(&dir, format!("{origin}/good/kino-update.json"));
            assert_eq!(relaunched.resume_or_clear().await, None);
            assert_eq!(relaunched.state().status, UpdateStatus::ReadyToRestart);
            assert_eq!(relaunched.staged_app(), Some(staged));

            let bad = updater(&dir, format!("{origin}/bad/kino-update.json"));
            bad.check_for_updates().await.expect("check");
            assert!(bad.download_update().await.is_err());
            let state = bad.state();
            assert_eq!(state.status, UpdateStatus::Error);
            assert_eq!(
                state.error.as_deref(),
                Some("The downloaded update failed verification and was rejected.")
            );
            assert!(bad.staged_app().is_none());
            assert!(!dir.join("updates").join("staged").exists());

            let same = updater(&dir, format!("{origin}/same/kino-update.json"));
            assert_eq!(
                same.check_for_updates().await.expect("check").status,
                UpdateStatus::UpToDate
            );
            let missing = updater(&dir, format!("{origin}/none/kino-update.json"));
            assert!(missing.check_for_updates().await.is_err());
            assert_eq!(
                missing.state().error.as_deref(),
                Some("No update is published yet.")
            );

            // A failed install is reported once and its files are deleted.
            fs::create_dir_all(dir.join("updates")).unwrap();
            fs::write(
                dir.join("updates").join(INSTALL_LOG),
                "The old one was kept.\n",
            )
            .unwrap();
            assert_eq!(
                same.resume_or_clear().await.as_deref(),
                Some("The old one was kept.")
            );
            assert!(!dir.join("updates").exists());
            let _ = fs::remove_dir_all(&dir);
        }
    }
}
