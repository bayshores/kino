//! The cookies and saved data a filmed page leaves behind. Each shoot's store is written down before
//! its page opens and crossed off once it is deleted, so that a kino that quit in the middle of a
//! shoot leaves nothing for good: the app deletes it when it opens, or the end of the next shoot.
//!
//! `kino-apps` writes the same kind of note about a Mac app whose window it moved past the corner
//! of the screen, and deletes it once the window is back.

use std::path::PathBuf;

use kino_platform::HelperKind;
use kino_platform::browser::BrowserHelper;
use kino_store::write_atomic;

use crate::AgentService;
use crate::shoot::helper_binary;
use crate::types::AgentError;

fn list(svc: &AgentService) -> PathBuf {
    svc.config().data_dir.join("film-stores.json")
}

fn read(svc: &AgentService) -> Vec<String> {
    let text = std::fs::read(list(svc)).unwrap_or_default();
    serde_json::from_slice(&text).unwrap_or_default()
}

fn write(svc: &AgentService, stores: &[String]) -> Result<(), AgentError> {
    if stores.is_empty() {
        let _ = std::fs::remove_file(list(svc));
        return Ok(());
    }
    write_atomic(&list(svc), serde_json::json!(stores).to_string().as_bytes())?;
    Ok(())
}

/// Where `kino-apps` notes which windows it moved.
pub(crate) fn moved(svc: &AgentService) -> PathBuf {
    svc.config().data_dir.join("film-app.json")
}

/// Lets go of a page or an app. Answers why an app stays open, or that it is back when its helper
/// had quit without bringing it back.
pub(crate) async fn let_go(svc: &AgentService, browser: &BrowserHelper) -> Option<String> {
    let stays = browser.close().await;
    let back = bring_back(svc).await;
    stays.or(back)
}

async fn bring_back(svc: &AgentService) -> Option<String> {
    let moved = moved(svc);
    if !moved.exists() {
        return None;
    }
    let lost = "The window of the app kino filmed can still stand past the corner of the screen. kino tries again to bring it back when it opens next. Until then the person can quit that app and open it again.";
    let Ok(helper) = helper_binary(svc, HelperKind::Apps) else {
        return Some(lost.into());
    };
    let apps = BrowserHelper::for_apps(helper);
    let back = apps.restore(&moved).await;
    apps.close().await;
    back.unwrap_or_else(|_| Some(lost.into()))
}

pub(crate) fn remember(svc: &AgentService, store: &str) -> Result<(), AgentError> {
    let mut stores = read(svc);
    if !stores.iter().any(|known| known == store) {
        stores.push(store.to_string());
        write(svc, &stores)?;
    }
    Ok(())
}

impl AgentService {
    /// Deletes what a shoot left behind when kino quit in the middle of it. For the app, when it
    /// opens: a tool that shares its data folder does not know whether another kino films now.
    pub async fn forget_filmed_pages(&self) {
        let open = self.shoots().open.lock().await;
        if open.is_none() {
            bring_back(self).await;
            remove_all(self).await;
        }
    }
}

/// Deletes every store written down. Only while no page is open. What fails stays on the list.
pub(crate) async fn remove_all(svc: &AgentService) {
    if !list(svc).exists() {
        return;
    }
    let Ok(helper) = helper_binary(svc, HelperKind::Browser) else {
        return;
    };
    let browser = BrowserHelper::new(helper);
    let mut left = Vec::new();
    for store in read(svc) {
        if browser.remove_store(&store).await.is_err() {
            left.push(store);
        }
    }
    browser.close().await;
    let _ = write(svc, &left);
}
