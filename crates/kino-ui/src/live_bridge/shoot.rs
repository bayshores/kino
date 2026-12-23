//! What the filming screen asks of the engine. The window may ask at any time: nothing here waits.

use std::path::PathBuf;

use kino_agent::AgentError;
use kino_agent::shoot_screen::{ShootButton, ShootEnd, ShootScreen};
use tokio::task::JoinHandle;

use super::{LiveDesktopBridge, LiveEvent, push_event};

impl LiveDesktopBridge {
    /// The shoot of the video `project_id`, as it is this moment.
    pub fn filming(&self, project_id: &str) -> Option<ShootScreen> {
        (self.service.shoot_screen()).filter(|screen| screen.project == project_id)
    }

    /// The person pressed a button of the filming screen of this video. Why it did not work is told
    /// in a toast.
    pub fn steer_shoot(&self, project: String, button: ShootButton) {
        let service = self.service.clone();
        self.or_flash(async move { service.steer_shoot(&project, button).await });
    }

    /// The last shoot, once it is over.
    pub fn filmed(&self) -> Option<ShootEnd> {
        self.service.shoot_end()
    }

    /// The person typed another address, which is their yes for it. Gives the full address.
    pub fn film_other_site(
        &self,
        project: String,
        typed: String,
    ) -> JoinHandle<Result<String, AgentError>> {
        let service = self.service.clone();
        (self.rt).spawn(async move { service.film_other_site(&project, &typed).await })
    }

    /// Their yes to film what is missing. Gives the names of the clips left.
    pub fn film_the_rest(&self, project: String) -> JoinHandle<Result<Vec<String>, AgentError>> {
        let service = self.service.clone();
        (self.rt).spawn(async move { service.film_the_rest(&project).await })
    }

    /// The person wants a filmed clip again, while the camera runs.
    pub fn film_clip_again(&self, project: String, clip: String) {
        let service = self.service.clone();
        self.or_flash(async move { service.film_clip_again(&project, &clip).await });
    }

    /// Brings kino's browser window to the front again, for signing in.
    pub fn show_sign_in(&self) {
        let service = self.service.clone();
        self.or_flash(async move { service.show_sign_in().await });
    }

    /// Does `work` beside the window, and shows the person why it could not be done.
    fn or_flash(&self, work: impl Future<Output = Result<(), AgentError>> + Send + 'static) {
        let (queue, notify) = (self.event_rx.clone(), self.notify_tx.clone());
        self.rt.spawn(async move {
            if let Err(error) = work.await {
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use kino_agent::{AgentService, ServiceConfig};

    use super::super::tests::TempDir;
    use super::*;

    /// A button can be pressed as the shoot ends. The person reads why nothing happened.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_button_pressed_too_late_says_why() {
        let temp = TempDir::new("shoot-late");
        let mut config = ServiceConfig::new(&temp.path);
        config.no_outside = true;
        let service = Arc::new(AgentService::open(config).expect("an engine"));
        let bridge = LiveDesktopBridge::start(service, tokio::runtime::Handle::current());
        let project = || "p1".to_string();
        assert!(bridge.film_the_rest(project()).await.unwrap().is_err());
        let other = bridge.film_other_site(project(), "two words".into());
        assert!(other.await.unwrap().is_err());

        bridge.steer_shoot(project(), ShootButton::Pause);
        bridge.film_clip_again(project(), "Home page".into());
        bridge.show_sign_in();
        let mut told = Vec::new();
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            told.extend(bridge.drain_events().into_iter().filter_map(|e| match e {
                LiveEvent::ErrorFlash(text) => Some(text),
                _ => None,
            }));
            if told.len() >= 3 {
                break;
            }
        }
        told.sort();
        assert_eq!(told.len(), 3, "{told:?}");
        assert!(told[0].contains("Nobody is signing in now."), "{told:?}");
        assert!(told[1].contains("Nothing is being filmed now."), "{told:?}");
        assert!(told[2].contains("Nothing is being filmed."), "{told:?}");
    }
}
