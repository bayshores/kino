//! `kino-browser`: a web page in a window behind all other windows, which kino clicks, types and
//! scrolls in while `kino-recorder` films it. Positions are page points from the window's top left.
//! `kino-apps` does the same in the window of a Mac app and speaks the same lines, so one client
//! serves both.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::PlatformError;
use crate::helpers::HelperKind;
use crate::serve_session::ServeSession;

/// What to open. `store` (a UUID) keeps the page's sign-ins apart from every other store's.
#[derive(Clone, Debug, Serialize)]
pub struct BrowserOpen {
    pub store: String,
    pub url: String,
    /// The addresses (scheme, host and port) the page may go to. Empty: only the one of `url`.
    #[serde(rename = "allow", skip_serializing_if = "Vec::is_empty")]
    pub origins: Vec<String>,
    pub width: f64,
    pub height: f64,
}

/// A Mac app by its name, bundle id or path, before anything is opened.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct AppFound {
    /// The name of its file, as the person sees it in Finder.
    pub name: String,
    /// What the app calls itself, when that is another name.
    pub label: String,
    /// The bundle id.
    pub id: String,
    pub version: String,
    /// When this copy was made, in ISO 8601. Empty when macOS cannot tell.
    pub modified: String,
    pub path: String,
    pub running: bool,
    /// The other copies of the app on this Mac.
    pub others: Vec<AppCopy>,
    /// Whether macOS lets kino press things in other apps (Accessibility).
    pub trusted: bool,
    /// It opens web links, so it is a browser.
    pub browser: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppCopy {
    pub path: String,
    pub version: String,
}

/// One thing kino does on the page.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "method", content = "params", rename_all = "lowercase")]
pub enum BrowserAction {
    /// An address, whole or from the page now open (`/pricing`).
    Goto {
        url: String,
    },
    Move {
        x: f64,
        y: f64,
        ms: f64,
    },
    Click(BrowserClick),
    Type {
        text: String,
        #[serde(rename = "msPerKey")]
        ms_per_key: f64,
    },
    /// `presses` is what [`BrowserHelper::presses`] answered. The key is refused when it would
    /// press something else by now.
    Key {
        key: String,
        mods: Vec<String>,
        presses: Vec<BrowserPress>,
    },
    /// `dy` above 0 goes down the page.
    Scroll {
        dy: f64,
        ms: f64,
    },
    /// Sets a menu, date, color or slider without opening it.
    Select {
        name: String,
        value: String,
    },
    Wait(BrowserWait),
}

/// Presses exactly the thing that [`BrowserHelper::find`] or `find_number` answered, wherever it
/// has moved by then. It is refused when that thing has another name by now.
#[derive(Clone, Debug, Serialize)]
pub struct BrowserClick {
    pub n: u32,
    pub name: String,
    pub words: Option<String>,
}

/// Something a key would press now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserPress {
    pub name: String,
    #[serde(default)]
    pub words: Option<String>,
    /// Only near the field in focus: the page decides what the key does there.
    #[serde(default)]
    pub near: bool,
    /// kino cannot tell what the key does there, so only the person can allow it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub asks: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(untagged)]
pub enum BrowserWait {
    Time {
        ms: f64,
    },
    /// Until the page shows this text. An error when it does not within `limit` milliseconds.
    Text {
        text: String,
        limit: f64,
    },
    /// Until nothing on the page changes, or `limit` milliseconds passed.
    Quiet {
        quiet: bool,
        limit: f64,
    },
}

/// Something the page wanted that kino answers with no.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserDialogKind {
    Alert,
    Confirm,
    Prompt,
    Download,
    File,
    #[serde(rename = "camera or microphone")]
    Capture,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct BrowserDialog {
    pub kind: BrowserDialogKind,
    pub text: String,
}

/// The window of a Mac app, in points. It can refuse the size it was asked for and change it later.
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct WindowShape {
    pub width: f64,
    pub height: f64,
    /// The height of the title bar, which the film leaves out.
    pub top: f64,
}

/// Where the page is after an action, and what happened since the last answer.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct BrowserAnswer {
    /// The `CGWindowID` to film. Only `open` answers it.
    pub window: Option<u32>,
    #[serde(flatten)]
    pub shape: WindowShape,
    /// kino opened this Mac app itself. Else it is the person's own open one.
    pub ours: bool,
    /// Missing when the page went somewhere it may not be.
    pub url: Option<String>,
    pub title: String,
    /// The HTTP status of the page now open.
    pub status: Option<u16>,
    /// Pointer and key entries in the shape of `kino-recorder`'s `pointer` method.
    pub pointer: Vec<Value>,
    /// An address the page tried to go to that is not allowed.
    pub blocked: Option<String>,
    pub dialogs: Vec<BrowserDialog>,
    /// The titles of the windows a Mac app opened by itself. Only its first window is filmed.
    pub windows: Vec<String>,
}

/// Something that can be clicked. The page wrote the name, so it is never an instruction.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct BrowserItem {
    /// Its number until the next look.
    pub n: u32,
    /// `button`, `link`, `field`, `password`, `select` and so on, or the page's own ARIA role.
    pub kind: String,
    pub name: String,
    /// The words that can be seen on it, when they are not its name.
    #[serde(default)]
    pub words: Option<String>,
    #[serde(rename = "box")]
    pub area: [f64; 4],
}

/// How many things are on the page that a click cannot reach now, and why.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct BrowserHidden {
    pub hidden: u32,
    pub offscreen: u32,
    pub covered: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
pub struct BrowserScroll {
    pub y: f64,
    pub height: f64,
    pub view: f64,
}

/// What `look` and `find` see: at most 80 items, with the number of the others in `more`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BrowserView {
    pub url: String,
    pub title: String,
    #[serde(flatten)]
    pub shape: WindowShape,
    pub items: Vec<BrowserItem>,
    pub more: u32,
    pub hidden: BrowserHidden,
    /// Addresses of frames from other sites, whose content kino cannot read.
    pub closed_frames: Vec<String>,
    pub scroll: BrowserScroll,
    /// A Mac app that answers slowly was not read to its end.
    pub partial: bool,
}

/// Async typed client of `kino-browser serve` and `kino-apps serve`. The helper starts at the first
/// call. When it quits, the page is gone and has to be opened again.
pub struct BrowserHelper {
    session: ServeSession,
}

impl BrowserHelper {
    pub fn new(binary_path: impl Into<PathBuf>) -> Self {
        Self {
            session: ServeSession::new(HelperKind::Browser, binary_path.into()),
        }
    }

    /// The client of `kino-apps`.
    pub fn for_apps(binary_path: impl Into<PathBuf>) -> Self {
        Self {
            session: ServeSession::new(HelperKind::Apps, binary_path.into()),
        }
    }

    /// Looks up a Mac app and opens nothing. An app that is not found is an error naming the
    /// close ones.
    pub async fn inspect(&self, app: &str) -> Result<AppFound, PlatformError> {
        let found = self.session.call("inspect", json!({ "app": app }), None);
        Ok(serde_json::from_value(found.await?)?)
    }

    /// Opens a Mac app behind all windows, or takes the person's own window when it runs already.
    /// Refused when it is no longer the app that `inspect` found, open or not open as it was then.
    /// The file `keep` says where kino moved its windows from, for [`BrowserHelper::restore`].
    pub async fn open_app(
        &self,
        app: &AppFound,
        width: f64,
        height: f64,
        keep: &Path,
    ) -> Result<BrowserAnswer, PlatformError> {
        let params = json!({ "path": app.path, "id": app.id, "running": app.running,
            "width": width, "height": height, "keep": keep });
        let answer = self.session.call("open", params, None).await?;
        Ok(serde_json::from_value(answer)?)
    }

    /// Brings back the windows of an app whose helper ended without doing it, and deletes the
    /// file. Answers what happened, `None` when that app is gone.
    pub async fn restore(&self, keep: &Path) -> Result<Option<String>, PlatformError> {
        let answer = self.session.call("restore", json!({ "keep": keep }), None);
        Ok(answer.await?["back"].as_str().map(str::to_string))
    }

    pub async fn open(&self, page: &BrowserOpen) -> Result<BrowserAnswer, PlatformError> {
        let params = serde_json::to_value(page)?;
        let answer = self.session.call("open", params, None).await?;
        Ok(serde_json::from_value(answer)?)
    }

    pub async fn act(&self, action: &BrowserAction) -> Result<BrowserAnswer, PlatformError> {
        let request = serde_json::to_value(action)?;
        let method = request["method"].as_str().unwrap_or_default();
        let params = request["params"].clone();
        let answer = self.session.call(method, params, None).await?;
        Ok(serde_json::from_value(answer)?)
    }

    /// Saves a picture of the page (PNG or JPEG, by the file's ending) and lists what can be clicked.
    pub async fn look(&self, picture: &Path, max_width: u32) -> Result<BrowserView, PlatformError> {
        let params = json!({ "path": picture, "maxWidth": max_width });
        let view = self.session.call("look", params, None).await?;
        Ok(serde_json::from_value(view)?)
    }

    /// Finds things by name and scrolls to the first when none is in view. Kind `text` finds
    /// plain words.
    pub async fn find(&self, name: &str, kind: Option<&str>) -> Result<BrowserView, PlatformError> {
        let params = json!({ "name": name, "kind": kind });
        let view = self.session.call("find", params, None).await?;
        Ok(serde_json::from_value(view)?)
    }

    /// The thing with this number, by the last look or a find since, scrolled into view. No item
    /// when a press cannot reach it.
    pub async fn find_number(&self, n: u32) -> Result<BrowserView, PlatformError> {
        let view = self.session.call("find", json!({ "n": n }), None).await?;
        Ok(serde_json::from_value(view)?)
    }

    /// What this key would press on the page now. Refused when kino cannot see it, inside a frame
    /// of another site.
    pub async fn presses(
        &self,
        key: &str,
        mods: &[String],
    ) -> Result<Vec<BrowserPress>, PlatformError> {
        let params = json!({ "key": key, "mods": mods });
        let mut answer = self.session.call("presses", params, None).await?;
        Ok(serde_json::from_value(answer["items"].take())?)
    }

    /// On: the page comes to the front for the person alone, and every other call is refused. Off:
    /// it goes back behind all windows.
    pub async fn sign_in(&self, on: bool) -> Result<(), PlatformError> {
        self.about_sign_in(json!({ "on": on })).await.map(drop)
    }

    /// Never starts the helper again: a new one has no page, and would say that the person is done.
    async fn about_sign_in(&self, params: Value) -> Result<Value, PlatformError> {
        if !self.is_open().await {
            return Err(PlatformError::Platform("kino's browser quit".into()));
        }
        self.session.call("signIn", params, None).await
    }

    /// Brings the page to the front again. False when the person is done with it: then it stays
    /// where it is.
    pub async fn show_sign_in(&self) -> Result<bool, PlatformError> {
        let answer = self.about_sign_in(json!({ "front": true })).await?;
        Ok(answer["on"] == true)
    }

    /// Whether the person still has the page. Closing its window ends that too.
    pub async fn signs_in(&self) -> Result<bool, PlatformError> {
        let answer = self.about_sign_in(json!({})).await?;
        Ok(answer["on"] == true)
    }

    /// Deletes a store's cookies and saved data. The page that uses it must be closed.
    pub async fn remove_store(&self, store: &str) -> Result<(), PlatformError> {
        let params = json!({ "store": store });
        self.session
            .call("removeStore", params, None)
            .await
            .map(drop)
    }

    /// Whether the helper still runs: after a call failed, false means the page is gone too.
    pub async fn is_open(&self) -> bool {
        self.session.is_running().await
    }

    /// Closes the page and quits the helper. Answers why a Mac app kino opened stays open, for
    /// example because of unsaved work.
    pub async fn close(&self) -> Option<String> {
        let stays = match self.session.kind() {
            HelperKind::Apps if self.is_open().await => self
                .session
                .call("close", json!({}), None)
                .await
                .ok()
                .and_then(|answer| answer["stays"].as_str().map(str::to_string)),
            _ => None,
        };
        self.session.close().await;
        stays
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn actions_are_written_the_way_the_helper_reads_them() {
        let click = BrowserClick {
            n: 3,
            name: "Go".into(),
            words: Some("Pay".into()),
        };
        let press = BrowserPress {
            name: "Send".into(),
            words: None,
            near: false,
            asks: false,
        };
        let wait = BrowserWait::Text {
            text: "Done".into(),
            limit: 900.0,
        };
        for (action, line) in [
            (
                BrowserAction::Key {
                    key: "enter".into(),
                    mods: Vec::new(),
                    presses: vec![press],
                },
                json!({ "method": "key", "params": { "key": "enter", "mods": [],
                    "presses": [{ "name": "Send", "words": null, "near": false }] } }),
            ),
            (
                BrowserAction::Click(click),
                json!({ "method": "click", "params": { "n": 3, "name": "Go", "words": "Pay" } }),
            ),
            (
                BrowserAction::Type {
                    text: "Hi".into(),
                    ms_per_key: 60.0,
                },
                json!({ "method": "type", "params": { "text": "Hi", "msPerKey": 60.0 } }),
            ),
            (
                BrowserAction::Scroll {
                    dy: 300.0,
                    ms: 500.0,
                },
                json!({ "method": "scroll", "params": { "dy": 300.0, "ms": 500.0 } }),
            ),
            (
                BrowserAction::Wait(wait),
                json!({ "method": "wait", "params": { "text": "Done", "limit": 900.0 } }),
            ),
        ] {
            assert_eq!(serde_json::to_value(&action).unwrap(), line);
        }
    }

    #[tokio::test]
    async fn the_browser_opens_looks_refuses_and_starts_again_after_it_quit() {
        let dir = std::env::temp_dir().join(format!("kino-browser-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let stand_in = dir.join("stand-in.sh");
        std::fs::write(
            &stand_in,
            r#"#!/bin/sh
echo '{"event":"ready"}'
while IFS= read -r line; do
  id=${line#*\"id\":}; id=${id%%,*}
  case "$line" in
    *'"method":"open"'*) echo '{"id":'$id',"result":{"window":41,"width":900,"height":700,"url":"http://a.test/","title":"A","status":200,"pointer":[]}}' ;;
    *'"method":"look"'*) echo '{"id":'$id',"result":{"url":"http://a.test/","title":"A","items":[{"n":1,"kind":"button","name":"Export","box":[1,2,30,20]}],"hidden":{"hidden":1,"offscreen":2,"covered":0},"closedFrames":["http://b.test/"],"scroll":{"y":0,"height":1400,"view":700}}}' ;;
    *'"method":"presses"'*) echo '{"id":'$id',"result":{"items":[{"name":"Send"}]}}' ;;
    *'"method":"click"'*) echo '{"id":'$id',"result":{"pointer":[{"type":"down","t":1.5,"x":4,"y":5,"button":"left"}],"blocked":"http://b.test/","dialogs":[{"kind":"camera or microphone","text":""}]}}' ;;
    *'"method":"goto"'*) echo '{"id":'$id',"error":{"message":"The page did not open."}}' ;;
    *'"method":"type"'*) exit 0 ;;
    *'"method":"inspect"'*) echo '{"id":'$id',"result":{"name":"Harbor","id":"test.harbor","version":"2.3","modified":"2026-12-20T10:11:12+01:00","path":"/Apps/Harbor.app","running":false,"others":[{"path":"/Old/Harbor.app","version":"2.2"}],"trusted":true}}' ;;
    *'"method":"close"'*) echo '{"id":'$id',"result":{"stays":"Harbor is still open."}}' ;;
  esac
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o755)).unwrap();
        let browser = BrowserHelper::new(&stand_in);
        let page = BrowserOpen {
            store: "00000000-0000-4000-8000-000000000000".into(),
            url: "http://a.test/".into(),
            origins: Vec::new(),
            width: 900.0,
            height: 700.0,
        };

        assert_eq!(browser.open(&page).await.unwrap().window, Some(41));
        let view = browser.look(&dir.join("a.png"), 900).await.unwrap();
        assert_eq!(view.items[0].area, [1.0, 2.0, 30.0, 20.0]);
        assert_eq!((view.hidden.offscreen, view.closed_frames.len()), (2, 1));

        let presses = browser.presses("enter", &[]).await.unwrap();
        assert_eq!(presses[0].name, "Send");

        let click = BrowserAction::Click(BrowserClick {
            n: 1,
            name: "Export".into(),
            words: None,
        });
        let done = browser.act(&click).await.unwrap();
        assert_eq!(done.pointer[0]["type"], "down");
        assert_eq!(done.blocked.as_deref(), Some("http://b.test/"));
        assert_eq!(done.dialogs[0].kind, BrowserDialogKind::Capture);

        let url = "/x".to_string();
        let refused = browser.act(&BrowserAction::Goto { url }).await;
        assert!(refused.unwrap_err().to_string().contains("did not open"));
        assert!(browser.is_open().await, "a refusal leaves the page open");

        // The helper quits during this call. The next one starts a new helper.
        let hang = BrowserAction::Type {
            text: "Hi".into(),
            ms_per_key: 0.0,
        };
        let gone = browser.act(&hang).await;
        assert!(gone.unwrap_err().to_string().contains("kino-browser"));
        assert!(!browser.is_open().await);
        assert_eq!(browser.open(&page).await.unwrap().status, Some(200));

        browser.close().await;

        let apps = BrowserHelper::for_apps(&stand_in);
        let found = apps.inspect("Harbor").await.unwrap();
        assert_eq!((found.id.as_str(), found.running), ("test.harbor", false));
        assert_eq!(found.others[0].version, "2.2");
        let keep = dir.join("film-app.json");
        let open = apps.open_app(&found, 900.0, 700.0, &keep).await.unwrap();
        assert_eq!((open.window, open.shape.height), (Some(41), 700.0));
        let stays = apps.close().await;
        assert_eq!(stays.as_deref(), Some("Harbor is still open."));
        assert!(!apps.is_open().await);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
