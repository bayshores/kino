//! The update feed and the downloaded update: read the feed, pick this Mac's file, download and
//! check it, unpack it, and swap it in after kino quits.
//!
//! The feed is a small JSON file published with every release (`kino-update.json`):
//! `{"version":"0.2.0","files":[{"os":"macos","arch":"arm64","url":"...zip","sha512":"...","size":1}]}`.
//! A download is trusted only when its SHA-512 matches the feed and the app inside is signed by
//! the same developer team as the running app (see [`MacBundleVerifier`]).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha512};

/// Where the newest release publishes its feed.
pub const DEFAULT_FEED_URL: &str =
    "https://github.com/bayshores/kino/releases/latest/download/kino-update.json";

/// The bundle identifier every kino build carries (`packaging/Info.plist`).
pub const APP_BUNDLE_ID: &str = "org.kino.motion";

/// No update is larger than this; a feed that says otherwise is refused.
pub const MAX_UPDATE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

const MAX_FEED_BYTES: usize = 64 * 1024;
const NO_CONNECTION: &str = "Could not reach GitHub Releases. Check your internet connection.";
const FAILED_CHECK: &str = "The downloaded update failed verification and was rejected.";

/// One release, as the feed describes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateFeed {
    pub version: String,
    #[serde(default)]
    pub files: Vec<UpdateFile>,
}

/// One downloadable build of a release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateFile {
    /// `macos`.
    pub os: String,
    /// `arm64` or `x64`.
    pub arch: String,
    /// An `https://` address, or a file name next to the feed.
    pub url: String,
    /// SHA-512 of the file, in hex.
    pub sha512: String,
    /// Size of the file in bytes.
    pub size: u64,
}

/// Reads the feed's JSON. The version must be a plain `1.2.3`.
pub fn parse_feed(text: &str) -> Result<UpdateFeed, String> {
    let feed: UpdateFeed =
        serde_json::from_str(text).map_err(|e| format!("The update feed is unreadable: {e}"))?;
    if parse_version(&feed.version).is_none() {
        return Err(format!(
            "The update feed names an unreadable version: {}",
            feed.version
        ));
    }
    Ok(feed)
}

/// `1.2.3` (a leading `v` and anything after `-` or `+` are ignored) as three numbers.
pub fn parse_version(version: &str) -> Option<[u64; 3]> {
    let core = version.trim().trim_start_matches('v');
    let core = core.split(['-', '+']).next().unwrap_or("");
    let mut parts = [0u64; 3];
    let mut count = 0;
    for piece in core.split('.') {
        if count == 3 {
            return None;
        }
        parts[count] = piece.parse().ok()?;
        count += 1;
    }
    (count > 0).then_some(parts)
}

/// True when `candidate` is a later version than `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(new), Some(old)) => new > old,
        _ => false,
    }
}

/// The name the feed uses for this Mac's processor.
pub fn this_arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    }
}

/// The feed's file for this operating system and processor.
pub fn pick_file<'a>(feed: &'a UpdateFeed, os: &str, arch: &str) -> Option<&'a UpdateFile> {
    feed.files
        .iter()
        .find(|file| file.os == os && file.arch == arch)
}

/// The full address of a feed file: `https://` addresses as they are, plain names next to the
/// feed. Any other address must be on the feed's own server.
pub fn file_url(feed_url: &str, file: &UpdateFile) -> Result<String, String> {
    let url = file.url.trim();
    if url.starts_with("https://") {
        return Ok(url.to_string());
    }
    if url.contains("://") {
        let origin_end = feed_url
            .find("://")
            .and_then(|at| feed_url[at + 3..].find('/').map(|slash| at + 3 + slash))
            .unwrap_or(feed_url.len());
        let origin = &feed_url[..origin_end];
        if url.starts_with(origin) && url[origin.len()..].starts_with('/') {
            return Ok(url.to_string());
        }
        return Err("The update feed points at an address that is not secure.".into());
    }
    if url.is_empty() || url.contains("..") {
        return Err("The update feed names no usable file.".into());
    }
    let folder = feed_url.rsplit_once('/').map_or(feed_url, |(dir, _)| dir);
    Ok(format!("{folder}/{url}"))
}

fn network_error(err: &reqwest::Error) -> String {
    if err.is_connect() || err.is_timeout() || err.is_request() || err.is_body() {
        NO_CONNECTION.into()
    } else {
        format!("The update could not be fetched: {err}")
    }
}

/// Fetches and reads the feed.
pub async fn fetch_feed(client: &reqwest::Client, feed_url: &str) -> Result<UpdateFeed, String> {
    let response = client
        .get(feed_url)
        .send()
        .await
        .map_err(|e| network_error(&e))?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Err("No update is published yet.".into());
    }
    if !response.status().is_success() {
        return Err(format!(
            "GitHub Releases answered {} for the update feed.",
            response.status().as_u16()
        ));
    }
    let body = response.bytes().await.map_err(|e| network_error(&e))?;
    if body.len() > MAX_FEED_BYTES {
        return Err("The update feed is too large to be real.".into());
    }
    parse_feed(&String::from_utf8_lossy(&body))
}

/// Downloads `file` to `dest`, reporting whole percents, and checks its size and SHA-512.
/// A file that fails the check is deleted.
pub async fn download_file(
    client: &reqwest::Client,
    url: &str,
    file: &UpdateFile,
    dest: &Path,
    on_percent: &(dyn Fn(u8) + Send + Sync),
) -> Result<(), String> {
    if file.size == 0 || file.size > MAX_UPDATE_BYTES {
        return Err("The update feed names an impossible file size.".into());
    }
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|e| network_error(&e))?;
    if !response.status().is_success() {
        return Err(format!(
            "GitHub Releases answered {} for the update file.",
            response.status().as_u16()
        ));
    }
    let mut out =
        fs::File::create(dest).map_err(|e| format!("Could not save the update file: {e}"))?;
    let mut hasher = Sha512::new();
    let mut received = 0u64;
    let mut last_percent = 0u8;
    let result = async {
        while let Some(chunk) = response.chunk().await.map_err(|e| network_error(&e))? {
            received += chunk.len() as u64;
            if received > file.size {
                return Err(FAILED_CHECK.to_string());
            }
            hasher.update(&chunk);
            out.write_all(&chunk)
                .map_err(|e| format!("Could not save the update file: {e}"))?;
            let percent = (received * 100 / file.size).min(100) as u8;
            if percent != last_percent {
                last_percent = percent;
                on_percent(percent);
            }
        }
        out.flush()
            .map_err(|e| format!("Could not save the update file: {e}"))?;
        let digest: String = hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if received != file.size || !digest.eq_ignore_ascii_case(file.sha512.trim()) {
            return Err(FAILED_CHECK.to_string());
        }
        Ok(())
    }
    .await;
    if result.is_err() {
        let _ = fs::remove_file(dest);
    }
    result
}

/// Unpacks the downloaded zip into the empty folder `into` and returns the app inside it.
pub fn unpack(zip: &Path, into: &Path) -> Result<PathBuf, String> {
    let _ = fs::remove_dir_all(into);
    fs::create_dir_all(into).map_err(|e| format!("Could not unpack the update: {e}"))?;
    let status = Command::new("/usr/bin/ditto")
        .arg("-x")
        .arg("-k")
        .arg(zip)
        .arg(into)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("Could not unpack the update: {e}"))?;
    if !status.success() {
        return Err("Could not unpack the update.".into());
    }
    staged_app_in(into).ok_or_else(|| FAILED_CHECK.to_string())
}

/// Decides whether an unpacked app may replace the running one.
pub trait BundleVerifier: Send + Sync {
    /// `Ok` when `new_app` is kino `version`, signed by the developer of `running_app`.
    fn verify(&self, new_app: &Path, running_app: &Path, version: &str) -> Result<(), String>;
}

/// The real check, with macOS's own tools:
/// 1. the bundle identifier is kino's and the version is the one the feed promised;
/// 2. `codesign --verify --deep --strict` passes (nothing in the bundle was changed);
/// 3. the developer team equals the running app's. A running app without a team (a local build)
///    accepts only an app that Gatekeeper accepts (Developer ID signed and notarized).
pub struct MacBundleVerifier;

fn tool_output(program: &str, args: &[&std::ffi::OsStr]) -> Option<(bool, String)> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    Some((output.status.success(), text))
}

fn plist_value(app: &Path, key: &str) -> Option<String> {
    let plist = app.join("Contents").join("Info.plist");
    let (ok, text) = tool_output(
        "/usr/bin/plutil",
        &[
            "-extract".as_ref(),
            key.as_ref(),
            "raw".as_ref(),
            "-o".as_ref(),
            "-".as_ref(),
            plist.as_os_str(),
        ],
    )?;
    ok.then(|| text.trim().to_string())
}

/// The version an app bundle states (`CFBundleShortVersionString`).
pub fn bundle_version(app: &Path) -> Option<String> {
    plist_value(app, "CFBundleShortVersionString")
}

/// The one app inside an unpacked update folder.
pub fn staged_app_in(folder: &Path) -> Option<PathBuf> {
    let mut apps = fs::read_dir(folder)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "app") && path.is_dir());
    match (apps.next(), apps.next()) {
        (Some(app), None) => Some(app),
        _ => None,
    }
}

/// The developer team that signed `app`, or `None` for an unsigned or locally signed app.
pub fn signing_team(app: &Path) -> Option<String> {
    let (_, text) = tool_output(
        "/usr/bin/codesign",
        &["-dv".as_ref(), "--verbose=2".as_ref(), app.as_os_str()],
    )?;
    let team = text
        .lines()
        .find_map(|line| line.strip_prefix("TeamIdentifier="))?
        .trim();
    (!team.is_empty() && team != "not set").then(|| team.to_string())
}

impl BundleVerifier for MacBundleVerifier {
    fn verify(&self, new_app: &Path, running_app: &Path, version: &str) -> Result<(), String> {
        let rejected = |why: &str| format!("{FAILED_CHECK} ({why})");
        if plist_value(new_app, "CFBundleIdentifier").as_deref() != Some(APP_BUNDLE_ID) {
            return Err(rejected("it is not kino"));
        }
        if plist_value(new_app, "CFBundleShortVersionString").as_deref() != Some(version) {
            return Err(rejected("it is not the promised version"));
        }
        let sealed = tool_output(
            "/usr/bin/codesign",
            &[
                "--verify".as_ref(),
                "--deep".as_ref(),
                "--strict".as_ref(),
                new_app.as_os_str(),
            ],
        );
        if !sealed.is_some_and(|(ok, _)| ok) {
            return Err(rejected("its code signature is broken"));
        }
        let new_team =
            signing_team(new_app).ok_or_else(|| rejected("it is not signed by a developer"))?;
        match signing_team(running_app) {
            Some(team) if team == new_team => Ok(()),
            Some(_) => Err(rejected("it is signed by another developer")),
            None => {
                let accepted = tool_output(
                    "/usr/sbin/spctl",
                    &[
                        "--assess".as_ref(),
                        "--type".as_ref(),
                        "execute".as_ref(),
                        new_app.as_os_str(),
                    ],
                );
                if accepted.is_some_and(|(ok, _)| ok) {
                    Ok(())
                } else {
                    Err(rejected("macOS does not accept its signature"))
                }
            }
        }
    }
}

/// Why kino cannot replace itself where it is installed, in words for the person, or `None`.
pub fn install_blocker(running_app: &Path) -> Option<String> {
    const MOVE_IT: &str = "kino cannot update itself from this folder. Move kino to the Applications folder, then check again.";
    if running_app
        .components()
        .any(|part| part.as_os_str() == "AppTranslocation")
    {
        return Some(MOVE_IT.into());
    }
    let parent = running_app.parent()?;
    let probe = parent.join(format!(".kino-update-probe-{}", std::process::id()));
    match fs::File::create(&probe) {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            None
        }
        Err(_) => Some(MOVE_IT.into()),
    }
}

/// Runs after kino quits: waits for the old process to end, moves the old app aside, moves the
/// new one in, and opens it. If the new app cannot be moved in, the old one is put back.
/// Arguments: process id, new app, installed app, backup path, log file, command that opens it.
const SWAP_SCRIPT: &str = r#"#!/bin/sh
pid="$1"; new="$2"; target="$3"; backup="$4"; log="$5"; opener="$6"
tries=0
while kill -0 "$pid" 2>/dev/null; do
  tries=$((tries + 1))
  if [ "$tries" -gt 600 ]; then
    echo "kino did not quit, so the update was not installed." >"$log"
    exit 1
  fi
  sleep 0.1
done
rm -rf "$backup"
if ! mv "$target" "$backup" 2>/dev/null; then
  echo "The old kino could not be moved, so the update was not installed." >"$log"
  "$opener" "$target"
  exit 1
fi
if ! mv "$new" "$target" 2>/dev/null; then
  mv "$backup" "$target"
  echo "The new kino could not be put in place, so the old one was kept." >"$log"
  "$opener" "$target"
  exit 1
fi
rm -rf "$backup"
"$opener" "$target"
"#;

/// The name of the file the swap leaves in the updates folder when it fails.
pub const INSTALL_LOG: &str = "install.log";

/// The command that swaps `new_app` in for `running_app` once process `pid` has ended, then
/// runs `opener` on the installed app. Its files live in `work_dir`.
pub fn swap_command(
    new_app: &Path,
    running_app: &Path,
    work_dir: &Path,
    pid: u32,
    opener: &str,
) -> Result<Command, String> {
    let script = work_dir.join("swap.sh");
    fs::write(&script, SWAP_SCRIPT).map_err(|e| format!("Could not start the update: {e}"))?;
    let mut command = Command::new("/bin/sh");
    command
        .arg(&script)
        .arg(pid.to_string())
        .arg(new_app)
        .arg(running_app)
        .arg(work_dir.join("old.app"))
        .arg(work_dir.join(INSTALL_LOG))
        .arg(opener)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

/// Starts the swap in its own process group, so it outlives this app, and returns at once.
/// `KINO_UPDATE_NO_RELAUNCH=1` installs without opening kino again (for scripted installs).
pub fn spawn_swap(new_app: &Path, running_app: &Path, work_dir: &Path) -> Result<(), String> {
    let stay_closed = std::env::var("KINO_UPDATE_NO_RELAUNCH").ok().as_deref() == Some("1");
    let opener = if stay_closed {
        "/usr/bin/true"
    } else {
        "/usr/bin/open"
    };
    let mut command = swap_command(new_app, running_app, work_dir, std::process::id(), opener)?;
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not start the update: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feed_names_the_file_for_this_mac_and_only_newer_versions_count() {
        let feed = parse_feed(
            r#"{"version":"0.3.0","files":[
                {"os":"macos","arch":"x64","url":"kino-x64.zip","sha512":"aa","size":3},
                {"os":"macos","arch":"arm64","url":"https://example.com/kino-arm64.zip","sha512":"bb","size":4}]}"#,
        )
        .expect("feed parses");
        let feed_url =
            "https://github.com/bayshores/kino/releases/latest/download/kino-update.json";
        let intel = pick_file(&feed, "macos", "x64").expect("x64 file");
        assert_eq!(
            file_url(feed_url, intel).unwrap(),
            "https://github.com/bayshores/kino/releases/latest/download/kino-x64.zip"
        );
        let arm = pick_file(&feed, "macos", "arm64").expect("arm64 file");
        assert_eq!(
            file_url(feed_url, arm).unwrap(),
            "https://example.com/kino-arm64.zip"
        );
        assert!(pick_file(&feed, "windows", "x64").is_none());

        assert!(is_newer("0.3.0", "0.2.9"));
        assert!(is_newer("v0.10.0", "0.9.5"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.1.9", "0.2.0"));
        assert!(!is_newer("soon", "0.2.0"));
        assert!(parse_feed(r#"{"version":"soon","files":[]}"#).is_err());
    }

    #[test]
    fn feed_files_on_other_plain_http_servers_are_refused() {
        let file = |url: &str| UpdateFile {
            os: "macos".into(),
            arch: "arm64".into(),
            url: url.into(),
            sha512: String::new(),
            size: 1,
        };
        let feed_url = "http://127.0.0.1:4000/feed/kino-update.json";
        assert!(file_url(feed_url, &file("http://evil.example/kino.zip")).is_err());
        assert!(file_url(feed_url, &file("../../kino.zip")).is_err());
        assert_eq!(
            file_url(feed_url, &file("http://127.0.0.1:4000/kino.zip")).unwrap(),
            "http://127.0.0.1:4000/kino.zip"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn swap_puts_the_new_app_in_place_and_keeps_the_old_one_when_it_cannot() {
        let dir = std::env::temp_dir().join(format!("kino-swap-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let work = dir.join("updates");
        let installed = dir.join("Applications").join("kino.app");
        let staged = work.join("staged").join("kino.app");
        fs::create_dir_all(&installed).unwrap();
        fs::create_dir_all(&staged).unwrap();
        fs::write(installed.join("mark"), "old").unwrap();
        fs::write(staged.join("mark"), "new").unwrap();
        let mut ended = Command::new("/usr/bin/true").spawn().unwrap();
        let ended_pid = ended.id();
        ended.wait().unwrap();

        let status = swap_command(&staged, &installed, &work, ended_pid, "/usr/bin/true")
            .unwrap()
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(fs::read_to_string(installed.join("mark")).unwrap(), "new");
        assert!(!work.join("old.app").exists());
        assert!(!work.join(INSTALL_LOG).exists());

        // The new app is gone (already moved): the swap fails and the installed app stays.
        let status = swap_command(&staged, &installed, &work, ended_pid, "/usr/bin/true")
            .unwrap()
            .status()
            .unwrap();
        assert!(!status.success());
        assert_eq!(fs::read_to_string(installed.join("mark")).unwrap(), "new");
        assert!(
            fs::read_to_string(work.join(INSTALL_LOG))
                .unwrap()
                .contains("old one was kept")
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
