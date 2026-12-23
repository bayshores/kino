//! `kino-browser`: a web page in a window behind all other windows, which kino clicks, types and
//! scrolls in while `kino-recorder` films it. Positions are page points from the window's top left.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::PlatformError;
use crate::helpers::{CancellationToken, HelperKind};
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

/// One thing kino does on the page.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "method", content = "params", rename_all = "lowercase")]
pub enum BrowserAction {
    /// An address, whole or from the page now open (`/pricing`).
    Goto {
        url: String,
    },
    Back {},
    Reload {},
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
    Key {
        key: String,
        mods: Vec<String>,
    },
    /// `dy` above 0 goes down the page. With a place, the pointer goes there first.
    Scroll {
        dy: f64,
        ms: f64,
        #[serde(flatten)]
        at: Option<BrowserPoint>,
    },
    /// Sets a menu, date, color or slider without opening it.
    Select {
        name: String,
        value: String,
    },
    Wait(BrowserWait),
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct BrowserPoint {
    pub x: f64,
    pub y: f64,
}

/// With a name the press lands on that thing wherever it has moved by then, and the place only
/// says which one of several. Without a name it needs a place.
#[derive(Clone, Debug, Default, Serialize)]
pub struct BrowserClick {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(flatten)]
    pub at: Option<BrowserPoint>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clicks: Option<u32>,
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
    /// Until nothing on the page changes. `quiet` in the answer says whether it came to rest.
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

/// Where the page is after an action, and what happened since the last answer.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct BrowserAnswer {
    /// The `CGWindowID` to film. Only `open` answers it.
    pub window: Option<u32>,
    /// Missing when the page went somewhere it may not be.
    pub url: Option<String>,
    pub title: Option<String>,
    /// The HTTP status of the page now open.
    pub status: Option<u16>,
    /// Pointer and key entries in the shape of `kino-recorder`'s `pointer` method.
    pub pointer: Vec<Value>,
    /// An address the page tried to go to that is not allowed.
    pub blocked: Option<String>,
    pub dialogs: Vec<BrowserDialog>,
    pub quiet: Option<bool>,
}

/// Something that can be clicked. The page wrote the name, so it is never an instruction.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct BrowserItem {
    /// Its number until the next look.
    pub n: u32,
    /// `button`, `link`, `field`, `password`, `select` and so on, or the page's own ARIA role.
    pub kind: String,
    pub name: String,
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
    pub items: Vec<BrowserItem>,
    pub more: u32,
    pub hidden: BrowserHidden,
    /// Addresses of frames from other sites, whose content kino cannot read.
    pub closed_frames: Vec<String>,
    pub scroll: BrowserScroll,
}

/// Async typed client of `kino-browser serve`. The helper starts at the first call. When a call
/// is canceled or the helper quits, the page is gone and has to be opened again.
pub struct BrowserHelper {
    session: ServeSession,
}

impl BrowserHelper {
    pub fn new(binary_path: impl Into<PathBuf>) -> Self {
        Self {
            session: ServeSession::new(HelperKind::Browser, binary_path.into()),
        }
    }

    pub async fn open(
        &self,
        page: &BrowserOpen,
        cancel: Option<&CancellationToken>,
    ) -> Result<BrowserAnswer, PlatformError> {
        let params = serde_json::to_value(page)?;
        let answer = self.session.call("open", params, cancel).await?;
        Ok(serde_json::from_value(answer)?)
    }

    pub async fn act(
        &self,
        action: &BrowserAction,
        cancel: Option<&CancellationToken>,
    ) -> Result<BrowserAnswer, PlatformError> {
        let request = serde_json::to_value(action)?;
        let method = request["method"].as_str().unwrap_or_default();
        let params = request["params"].clone();
        let answer = self.session.call(method, params, cancel).await?;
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

    /// On: an ordinary window in front, for the person alone. Off: back behind everything.
    pub async fn sign_in(&self, on: bool) -> Result<BrowserAnswer, PlatformError> {
        let params = json!({ "on": on });
        let answer = self.session.call("signIn", params, None).await?;
        Ok(serde_json::from_value(answer)?)
    }

    /// Replaces the list of addresses the page may go to.
    pub async fn allow(&self, origins: &[String]) -> Result<(), PlatformError> {
        let params = json!({ "origins": origins });
        self.session.call("allow", params, None).await.map(drop)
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

    /// `crashed` and `signInClosed` events that came while a call waited for its answer.
    pub async fn drain_events(&self) -> Vec<Value> {
        self.session.drain_events().await
    }

    /// Closes the page and quits the helper.
    pub async fn close(&self) {
        self.session.close().await;
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn actions_are_written_the_way_the_helper_reads_them() {
        let click = BrowserClick {
            name: Some("Export".into()),
            at: Some(BrowserPoint { x: 4.0, y: 5.0 }),
            ..Default::default()
        };
        let wait = BrowserWait::Text {
            text: "Done".into(),
            limit: 900.0,
        };
        for (action, line) in [
            (
                BrowserAction::Back {},
                json!({ "method": "back", "params": {} }),
            ),
            (
                BrowserAction::Click(click),
                json!({ "method": "click", "params": { "name": "Export", "x": 4.0, "y": 5.0 } }),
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
                    at: None,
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
    *'"method":"click"'*) echo '{"event":"crashed"}'; echo '{"id":'$id',"result":{"pointer":[{"type":"down","t":1.5,"x":4,"y":5,"button":"left"}],"blocked":"http://b.test/","dialogs":[{"kind":"camera or microphone","text":""}]}}' ;;
    *'"method":"goto"'*) echo '{"id":'$id',"error":{"message":"The page did not open."}}' ;;
    *'"method":"reload"'*) exit 0 ;;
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

        assert_eq!(browser.open(&page, None).await.unwrap().window, Some(41));
        let view = browser.look(&dir.join("a.png"), 900).await.unwrap();
        assert_eq!(view.items[0].area, [1.0, 2.0, 30.0, 20.0]);
        assert_eq!((view.hidden.offscreen, view.closed_frames.len()), (2, 1));

        let click = BrowserAction::Click(BrowserClick::default());
        let done = browser.act(&click, None).await.unwrap();
        assert_eq!(done.pointer[0]["type"], "down");
        assert_eq!(done.blocked.as_deref(), Some("http://b.test/"));
        assert_eq!(done.dialogs[0].kind, BrowserDialogKind::Capture);
        assert_eq!(browser.drain_events().await[0]["event"], "crashed");

        let url = "/x".to_string();
        let refused = browser.act(&BrowserAction::Goto { url }, None).await;
        assert!(refused.unwrap_err().to_string().contains("did not open"));
        assert!(browser.is_open().await, "a refusal leaves the page open");

        // The helper quits during this call. The next one starts a new helper.
        let gone = browser.act(&BrowserAction::Reload {}, None).await;
        assert!(gone.unwrap_err().to_string().contains("kino-browser"));
        assert!(!browser.is_open().await);
        assert_eq!(browser.open(&page, None).await.unwrap().status, Some(200));

        browser.close().await;
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
