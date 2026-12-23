//! A Swift helper that stays running and answers JSON lines: `kino-recorder serve`,
//! `kino-browser serve` and `kino-apps serve`. One line out is `{"id", "method", "params"}`; one
//! line back is `{"id", "result"}` or `{"id", "error": {"message"}}`. An `{"event"}` line can come
//! at any time, and the first line is `{"event": "ready"}`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

use crate::PlatformError;
use crate::helpers::{CancellationToken, HelperKind, sigkill_and_reap};

struct Running {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    events: Vec<Value>,
}

/// Starts the helper at the first call and talks to it, one call at a time.
pub(crate) struct ServeSession {
    kind: HelperKind,
    binary_path: PathBuf,
    running: Mutex<Option<Running>>,
}

impl ServeSession {
    pub(crate) fn new(kind: HelperKind, binary_path: PathBuf) -> Self {
        Self {
            kind,
            binary_path,
            running: Mutex::new(None),
        }
    }

    pub(crate) fn kind(&self) -> HelperKind {
        self.kind
    }

    pub(crate) fn binary_path(&self) -> &Path {
        &self.binary_path
    }

    fn failed(&self, what: &str) -> PlatformError {
        PlatformError::Platform(format!("{} {what}", self.kind.binary_name()))
    }

    /// `kino-apps` first puts the app it opened back in its place and quits it. For that reason
    /// it is also never killed when kino drops it: its closed stdin ends it.
    fn time_to_quit(&self) -> Duration {
        Duration::from_secs(if self.kind == HelperKind::Apps { 15 } else { 2 })
    }

    async fn start(&self) -> Result<Running, PlatformError> {
        let mut child = Command::new(&self.binary_path)
            .arg("serve")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(self.kind != HelperKind::Apps)
            .spawn()?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(self.failed("has no stdin or stdout"));
        };
        let mut stdout = BufReader::new(stdout);

        let ready = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let mut line = String::new();
                if stdout.read_line(&mut line).await? == 0 {
                    return Err(self.failed("exited before ready"));
                }
                if let Ok(message) = serde_json::from_str::<Value>(line.trim())
                    && message.get("event").and_then(Value::as_str) == Some("ready")
                {
                    return Ok(());
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            Err(PlatformError::Timeout {
                timeout_ms: 5000,
                context: format!("{} serve ready", self.kind.binary_name()),
            })
        });
        if let Err(error) = ready {
            sigkill_and_reap(&mut child).await;
            return Err(error);
        }
        Ok(Running {
            child,
            stdin,
            stdout,
            next_id: 1,
            events: Vec::new(),
        })
    }

    pub(crate) async fn call(
        &self,
        method: &str,
        params: Value,
        cancel: Option<&CancellationToken>,
    ) -> Result<Value, PlatformError> {
        let mut slot = self.running.lock().await;
        if slot.is_none() {
            *slot = Some(self.start().await?);
        }
        let running = slot.as_mut().expect("started above");
        let id = running.next_id;
        running.next_id += 1;

        let line = format!(
            "{}\n",
            json!({ "id": id, "method": method, "params": params })
        );
        // The outer error means the helper is gone, the inner one that it said no.
        let answer = async {
            running.stdin.write_all(line.as_bytes()).await?;
            running.stdin.flush().await?;
            loop {
                let mut line = String::new();
                if running.stdout.read_line(&mut line).await? == 0 {
                    return Err(self.failed("closed stdout unexpectedly"));
                }
                let Ok(message) = serde_json::from_str::<Value>(line.trim()) else {
                    continue;
                };
                if message.get("event").is_some() {
                    running.events.push(message);
                    continue;
                }
                if message.get("id").and_then(Value::as_u64) == Some(id) {
                    return Ok(match message.get("error") {
                        Some(error) => Err(PlatformError::Platform(
                            error
                                .get("message")
                                .and_then(Value::as_str)
                                .map_or_else(|| format!("{method} failed"), str::to_string),
                        )),
                        None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                    });
                }
            }
        };
        let canceled = async {
            match cancel {
                Some(token) => token.cancelled().await,
                None => std::future::pending().await,
            }
        };

        let gone = tokio::select! {
            answer = answer => match answer {
                Ok(answer) => return answer,
                Err(gone) => gone,
            },
            _ = canceled => PlatformError::Canceled(format!(
                "{} canceled via SIGKILL",
                self.kind.binary_name()
            )),
        };
        // The next call starts a new helper.
        if let Some(mut running) = slot.take() {
            sigkill_and_reap(&mut running.child).await;
        }
        Err(gone)
    }

    /// Whether the helper runs. A refusal leaves it running; a helper that quit is gone.
    pub(crate) async fn is_running(&self) -> bool {
        self.running.lock().await.is_some()
    }

    /// The events that came since the last time, while calls waited for their answers.
    pub(crate) async fn drain_events(&self) -> Vec<Value> {
        let mut slot = self.running.lock().await;
        slot.as_mut()
            .map(|running| std::mem::take(&mut running.events))
            .unwrap_or_default()
    }

    /// Closes the helper's stdin, its sign to quit, and stops it with `SIGKILL` if it does not.
    pub(crate) async fn close(&self) {
        let mut slot = self.running.lock().await;
        if let Some(mut running) = slot.take() {
            drop(running.stdin);
            let quit = tokio::time::timeout(self.time_to_quit(), running.child.wait()).await;
            if quit.is_err() {
                sigkill_and_reap(&mut running.child).await;
            }
        }
    }
}
