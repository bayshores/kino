//! What the filming screen asks of the engine. The window may ask at any time: nothing here waits.

use std::path::PathBuf;

use kino_agent::shoot_screen::{ShootButton, ShootScreen};

use super::{LiveDesktopBridge, LiveEvent, push_event};

impl LiveDesktopBridge {
    /// The shoot of the video `project_id`, as it is this moment.
    pub fn filming(&self, project_id: &str) -> Option<ShootScreen> {
        (self.service.shoot_screen()).filter(|screen| screen.project == project_id)
    }

    /// The person pressed a button of the filming screen. Why it did not work is told in a toast.
    pub fn steer_shoot(&self, button: ShootButton) {
        let service = self.service.clone();
        let (queue, notify) = (self.event_rx.clone(), self.notify_tx.clone());
        self.rt.spawn(async move {
            if let Err(error) = service.steer_shoot(button).await {
                push_event(&queue, &notify, LiveEvent::ErrorFlash(error.to_string()));
            }
        });
    }

    /// Turns the live picture of the filmed page on or off.
    pub fn watch_filming(&self, on: bool) {
        self.service.recorder().want_live(on);
        let service = self.service.clone();
        self.rt.spawn(async move {
            if let Err(error) = service.recorder().follow_wanted().await {
                eprintln!("kino: the live picture did not switch: {error}");
            }
        });
    }

    /// The file of a filmed clip.
    pub fn clip_file(&self, media_id: &str) -> PathBuf {
        self.service.media().media_path(media_id)
    }
}
