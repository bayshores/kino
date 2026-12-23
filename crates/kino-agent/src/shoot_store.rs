//! The cookies and saved data a filmed page leaves behind. Each shoot's store is written down before
//! its page opens and crossed off once it is deleted, so that a kino that quit in the middle of a
//! shoot leaves nothing for good: the app deletes it when it opens, or the end of the next shoot.

use std::path::PathBuf;

use kino_platform::browser::BrowserHelper;
use kino_store::write_atomic;

use crate::AgentService;
use crate::shoot::browser_binary;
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
        if !list(self).exists() {
            return;
        }
        let open = self.shoots().open.lock().await;
        if open.is_none()
            && let Ok(helper) = browser_binary(self, None)
        {
            let browser = BrowserHelper::new(helper);
            remove_all(self, &browser).await;
            browser.close().await;
        }
    }
}

/// Deletes every store written down. Only while no page is open. What fails stays on the list.
pub(crate) async fn remove_all(svc: &AgentService, browser: &BrowserHelper) {
    let mut left = Vec::new();
    for store in read(svc) {
        if browser.remove_store(&store).await.is_err() {
            left.push(store);
        }
    }
    let _ = write(svc, &left);
}
