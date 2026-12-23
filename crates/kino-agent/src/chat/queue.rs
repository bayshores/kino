//! The messages that wait in a chat until the agent's turn ends.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use chrono::Utc;
use serde::{Deserialize, Serialize};

use super::{ChatManager, ChatMessage, Keep, MAX_MESSAGE_BYTES, truncate_utf8};
use crate::AgentService;
use crate::types::AgentError;

/// Maximum queued follow-up prompts kept per chat thread.
pub const MAX_QUEUED_MESSAGES: usize = 20;

/// A prompt queued by the user to run automatically after the active agent turn ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedMessage {
    pub id: String,
    pub text: String,
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_time_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range_ms: Option<(i64, i64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spot: Option<(i64, i64)>,
}

impl QueuedMessage {
    pub fn frame_time_secs(&self) -> Option<f64> {
        self.frame_time_ms.map(|ms| ms as f64 / 1000.0)
    }

    pub fn range_secs(&self) -> Option<(f64, f64)> {
        self.range_ms
            .map(|(a, b)| (a as f64 / 1000.0, b as f64 / 1000.0))
    }
}

/// The waiting messages that are being sent, by chat and message id.
pub(super) type Sending = Arc<Mutex<HashSet<(String, String)>>>;

/// The right to send one waiting message. Only one is given at a time, and the message stays in
/// the queue until `ChatManager::send_queued` saves it in the chat. Dropped before that, the
/// message waits again.
#[derive(Debug)]
pub struct QueuedClaim {
    key: (String, String),
    item: QueuedMessage,
    sending: Sending,
}

impl QueuedClaim {
    pub fn item(&self) -> &QueuedMessage {
        &self.item
    }
}

impl Drop for QueuedClaim {
    fn drop(&mut self) {
        let mut sending = self.sending.lock().expect("sending lock poisoned");
        sending.remove(&self.key);
    }
}

impl ChatManager {
    /// Enqueue a prompt to run automatically after the current agent turn finishes.
    pub fn enqueue_message(
        &self,
        svc: &AgentService,
        chat_id: &str,
        text: &str,
        frame_time: Option<f64>,
        range: Option<(f64, f64)>,
        spot: Option<(i64, i64)>,
    ) -> Result<QueuedMessage, AgentError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(AgentError::InvalidInput(
                "Queued message cannot be empty.".to_string(),
            ));
        }
        let (thread, item) = self.change_thread(chat_id, |thread| {
            if thread.queued.len() >= MAX_QUEUED_MESSAGES {
                return Err(AgentError::InvalidInput(format!(
                    "{MAX_QUEUED_MESSAGES} messages are already waiting. Send or remove one first."
                )));
            }
            let item = QueuedMessage {
                id: format!("q{}", thread.next_queued),
                text: truncate_utf8(trimmed, MAX_MESSAGE_BYTES),
                at: Utc::now().to_rfc3339(),
                frame_time_ms: frame_time.map(|t| (t * 1000.0).round() as i64),
                range_ms: range
                    .map(|(a, b)| ((a * 1000.0).round() as i64, (b * 1000.0).round() as i64)),
                spot,
            };
            thread.next_queued += 1;
            thread.queued.push(item.clone());
            Ok((Keep::Saved, item))
        })?;
        self.emit_chat_event(svc, &thread, None);
        Ok(item)
    }

    /// Remove and return a waiting message the person took out. `None` when it had already left
    /// the queue; an error while it is being sent.
    pub fn remove_queued(
        &self,
        svc: &AgentService,
        chat_id: &str,
        queued_id: &str,
    ) -> Result<Option<QueuedMessage>, AgentError> {
        let (thread, item) = self.change_thread(chat_id, |thread| {
            let Some(idx) = thread.queued.iter().position(|q| q.id == queued_id) else {
                return Ok((Keep::Unchanged, None));
            };
            let key = (chat_id.to_string(), queued_id.to_string());
            let sending = self.sending.lock().expect("sending lock poisoned");
            if sending.contains(&key) {
                return Err(AgentError::InvalidInput(
                    "That message is being sent now.".to_string(),
                ));
            }
            Ok((Keep::Saved, Some(thread.queued.remove(idx))))
        })?;
        if item.is_some() {
            self.emit_chat_event(svc, &thread, None);
        }
        Ok(item)
    }

    /// Lets one sender have the waiting message `queued_id`. `None` when it left the queue, or
    /// when someone else sends it now.
    pub fn claim_queued(
        &self,
        chat_id: &str,
        queued_id: &str,
    ) -> Result<Option<QueuedClaim>, AgentError> {
        self.claim(chat_id, |queued, sending| {
            let item = queued.iter().find(|item| item.id == queued_id)?;
            (!sending.contains(&item.id.as_str())).then_some(item)
        })
    }

    /// Lets one sender have the message that waits longest. `None` when nothing waits, or while
    /// another message of this chat is being sent: the turn that one starts takes the next.
    pub fn claim_next_queued(&self, chat_id: &str) -> Result<Option<QueuedClaim>, AgentError> {
        self.claim(chat_id, |queued, sending| {
            queued.first().filter(|_| sending.is_empty())
        })
    }

    fn claim(
        &self,
        chat_id: &str,
        pick: impl for<'q> FnOnce(&'q [QueuedMessage], &[&str]) -> Option<&'q QueuedMessage>,
    ) -> Result<Option<QueuedClaim>, AgentError> {
        let (_, claim) = self.change_thread(chat_id, |thread| {
            let mut sending = self.sending.lock().expect("sending lock poisoned");
            let here = sending.iter().filter(|(chat, _)| chat == chat_id);
            let here: Vec<&str> = here.map(|(_, id)| id.as_str()).collect();
            let claim = pick(&thread.queued, &here).map(|item| QueuedClaim {
                key: (chat_id.to_string(), item.id.clone()),
                item: item.clone(),
                sending: Arc::clone(&self.sending),
            });
            if let Some(claim) = &claim {
                sending.insert(claim.key.clone());
            }
            Ok((Keep::Unchanged, claim))
        })?;
        Ok(claim)
    }

    /// Moves a waiting message into the chat as `text`, in one change: it is never in both places
    /// and never in neither. The right to send ends here, so the next message can go.
    pub fn send_queued(
        &self,
        svc: &AgentService,
        claim: QueuedClaim,
        text: &str,
        project_rev: Option<u64>,
    ) -> Result<ChatMessage, AgentError> {
        let (chat_id, queued_id) = &claim.key;
        let (thread, msg) = self.change_thread(chat_id, |thread| {
            let at = thread.queued.iter().position(|q| q.id == *queued_id);
            let at = at
                .ok_or_else(|| AgentError::NotFound("That message no longer waits.".to_string()))?;
            let msg = thread.add_user_message(text, project_rev)?;
            thread.queued.remove(at);
            Ok((Keep::Saved, msg))
        })?;
        self.emit_chat_event(svc, &thread, Some(&msg));
        Ok(msg)
    }
}
