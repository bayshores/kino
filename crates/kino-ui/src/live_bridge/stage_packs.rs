//! Background packs for the start screen.

use super::*;

/// Installs a background pack from a folder.
pub(super) async fn install_folder(ctx: &mut CommandCtx<'_>, path: String) {
    match install_stage_theme_from_folder(&ctx.service.config().data_dir, Path::new(&path)) {
        Ok(pack_name) => {
            crate::new_video::clear_stage_theme_asset_cache();
            ctx.state.mark_storage_dirty();
            ctx.sync().await;
            ctx.say(format!("Installed background pack \"{pack_name}\"."));
        }
        Err(err) => {
            ctx.fail(err);
        }
    }
}

/// Removes a background pack.
pub(super) async fn uninstall(ctx: &mut CommandCtx<'_>, id: String) {
    let dir = ctx.service.config().data_dir.join("stage-themes").join(&id);
    if !kino_schema::is_valid_stage_id(&id) {
        ctx.fail("Invalid background pack id.".to_string());
        return;
    }
    if dir.exists() {
        match fs::remove_dir_all(&dir) {
            Ok(()) => {
                crate::new_video::clear_stage_theme_asset_cache();
                if ctx.state.active_stage_theme_id.as_deref() == Some(id.as_str()) {
                    ctx.state.active_stage_theme_id = Some("rain-glass".to_string());
                }
                ctx.state.mark_storage_dirty();
                ctx.sync().await;
                ctx.say(format!("Removed background pack \"{id}\"."));
            }
            Err(err) => {
                ctx.fail(format!("Could not remove background pack: {err}"));
            }
        }
    } else {
        ctx.say(format!("Background pack \"{id}\" is not installed."));
    }
}

/// Downloads a background pack beside the bridge: it can take minutes, and the next command must
/// not wait for it.
pub(super) fn install_curated(ctx: &CommandCtx<'_>, id: String, repo: String, path: String) {
    if ctx.service.config().no_outside || kino_platform::is_outside_blocked() {
        ctx.fail("Offline mode is active; install a local folder instead.".to_string());
        return;
    }
    let data_dir = ctx.service.config().data_dir.clone();
    let (queue, notify) = (Arc::clone(ctx.queue), ctx.notify.clone());
    let back = ctx.state.cmd_tx.clone();
    ctx.rt.spawn(async move {
        let flash = match install_curated_stage_pack(&data_dir, &id, &repo, &path).await {
            Ok(name) => {
                crate::new_video::clear_stage_theme_asset_cache();
                // The bridge reads the packs again and sends them to the window.
                if let Some(back) = back.and_then(|back| back.upgrade()) {
                    let _ = back.send(UiCommand::RefreshAll);
                }
                LiveEvent::StatusFlash(format!("Installed background pack \"{name}\"."))
            }
            Err(why) => LiveEvent::ErrorFlash(why),
        };
        push_event(&queue, &notify, flash);
    });
}

fn install_stage_theme_from_folder(data_dir: &Path, src: &Path) -> Result<String, String> {
    if !src.is_dir() {
        return Err(format!("Folder not found: {}", src.display()));
    }
    let manifest_path = src.join("manifest.json");
    let raw = fs::read_to_string(&manifest_path)
        .map_err(|_| "That folder does not contain a manifest.json file.".to_string())?;
    let val: Value =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid manifest.json: {e}"))?;
    let id = val
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "manifest.json is missing an id field.".to_string())?;
    if !kino_schema::is_valid_stage_id(id) {
        return Err(format!("Background pack id \"{id}\" is not valid."));
    }
    let name = val
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(id)
        .to_string();

    let dest = data_dir.join("stage-themes").join(id);
    fs::create_dir_all(&dest).map_err(|e| format!("Could not create pack folder: {e}"))?;
    for entry in fs::read_dir(src).map_err(|e| format!("Could not read folder: {e}"))? {
        let entry = entry.map_err(|e| format!("Read entry error: {e}"))?;
        let p = entry.path();
        if p.is_file()
            && let Some(fname) = p.file_name()
        {
            fs::copy(&p, dest.join(fname))
                .map_err(|e| format!("Could not copy {}: {e}", p.display()))?;
        }
    }
    Ok(name)
}

pub(super) async fn install_curated_stage_pack(
    data_dir: &Path,
    id: &str,
    repo: &str,
    subpath: &str,
) -> Result<String, String> {
    if !kino_schema::is_valid_stage_id(id) {
        return Err("Invalid curated pack id.".to_string());
    }
    let failed = |why: &str| {
        format!(
            "Could not download \"{id}\" right now ({why}). You can also install a local pack folder."
        )
    };
    let Some(server) = read_runtime_file(&data_dir.join("runtime.json")) else {
        return Err(failed("kino's local server is not running"));
    };
    let mut curl = tokio::process::Command::new("curl")
        .args([
            "-sSL",
            "--fail-with-body",
            "--noproxy",
            "*",
            "--config",
            "-",
        ])
        .args(["-H", "Content-Type: application/json", "-d"])
        .arg(json!({ "id": id, "repo": repo, "path": subpath }).to_string())
        .arg(format!("{}/api/stage-themes/install-pack", server.origin))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| failed(&e.to_string()))?;
    // The owner's key goes in through curl's input: other programs can read a command line.
    if let Some(mut input) = curl.stdin.take() {
        let key = format!("header = \"x-kino-owner: {}\"\n", server.owner_token);
        let sent = input.write_all(key.as_bytes()).await;
        sent.map_err(|e| failed(&e.to_string()))?;
    }
    let output = curl.wait_with_output().await;
    let output = output.map_err(|e| failed(&e.to_string()))?;
    if output.status.success() {
        return Ok(id.to_string());
    }
    let answer: Option<Value> = serde_json::from_slice(&output.stdout).ok();
    let said = answer.as_ref().and_then(|answer| answer["error"].as_str());
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(failed(said.unwrap_or(stderr.trim())))
}
