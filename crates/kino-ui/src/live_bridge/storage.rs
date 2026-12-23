//! Caches and files on disk.

use super::*;

/// Empties one kind of cache.
pub(super) async fn clear_one(ctx: &mut CommandCtx<'_>, target: String) {
    let (total_files, total_bytes) = clear_cache_target(&ctx.service.config().data_dir, &target);
    ctx.state.mark_storage_dirty();
    ctx.sync().await;
    let msg = if total_files == 0 {
        format!("{target} cache is already empty.")
    } else {
        format!(
            "Cleared {} file(s) ({}) from {target} cache.",
            total_files,
            format_bytes(total_bytes)
        )
    };
    ctx.say(msg);
}

/// Shows a file in Finder.
pub(super) fn reveal(ctx: &mut CommandCtx<'_>, path: String) {
    let resolved = resolve_user_path(&path, &ctx.service.config().data_dir);
    if ctx.service.config().no_outside || kino_platform::is_outside_blocked() {
        ctx.say(format!("Path: {}", resolved.display()));
        return;
    }
    match kino_platform::reveal_in_finder(&resolved) {
        Ok(()) => {
            ctx.say(format!("Revealed {} in Finder.", resolved.display()));
        }
        Err(err) => {
            ctx.fail(format!("Could not reveal in Finder: {err}"));
        }
    }
}

/// Empties every cache.
pub(super) async fn clear_all(ctx: &mut CommandCtx<'_>) {
    let (total_files, total_bytes) = clear_cache_target(&ctx.service.config().data_dir, "all");
    ctx.state.mark_storage_dirty();
    ctx.sync().await;
    ctx.say(if total_files == 0 {
        "Caches are already empty.".to_string()
    } else {
        format!(
            "Cleared {total_files} cached file(s) ({}).",
            format_bytes(total_bytes)
        )
    });
}

fn clear_cache_target(data_dir: &Path, target: &str) -> (usize, u64) {
    let pruner = CachePruner::new(data_dir);
    let now_ms = now_epoch_ms();
    let mut files = 0usize;
    let mut bytes = 0u64;

    let clear_dir_files = |dir: &Path, f: &mut usize, b: &mut u64| {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if let Ok(meta) = fs::metadata(&p)
                    && meta.is_file()
                    && fs::remove_file(&p).is_ok()
                {
                    *f += 1;
                    *b = b.saturating_add(meta.len());
                }
            }
        }
    };

    match target {
        "preview" | "previews" => {
            clear_dir_files(
                &data_dir.join("cache").join("segments"),
                &mut files,
                &mut bytes,
            );
        }
        "frame" | "frames" => {
            for report in [
                pruner
                    .prune_flow(Some(0), Some(0), now_ms)
                    .unwrap_or_default(),
                pruner
                    .prune_check_proxy(Some(0), Some(0), now_ms)
                    .unwrap_or_default(),
                pruner
                    .prune_look(Some(0), Some(0), now_ms)
                    .unwrap_or_default(),
                pruner.prune_posters(Some(0), now_ms).unwrap_or_default(),
                pruner
                    .prune_shot_pictures(Some(0), now_ms)
                    .unwrap_or_default(),
            ] {
                files = files.saturating_add(report.count);
                bytes = bytes.saturating_add(report.bytes);
            }
        }
        "render" | "renders" => {
            let report = pruner.prune_renders(&DraftRenderPruneOptions {
                limit_bytes: 0,
                ..DraftRenderPruneOptions::default()
            });
            files = files.saturating_add(report.count);
            bytes = bytes.saturating_add(report.bytes);
        }
        _ => {
            for report in [
                pruner
                    .prune_flow(Some(0), Some(0), now_ms)
                    .unwrap_or_default(),
                pruner
                    .prune_check_proxy(Some(0), Some(0), now_ms)
                    .unwrap_or_default(),
                pruner
                    .prune_look(Some(0), Some(0), now_ms)
                    .unwrap_or_default(),
                pruner.prune_posters(Some(0), now_ms).unwrap_or_default(),
                pruner
                    .prune_shot_pictures(Some(0), now_ms)
                    .unwrap_or_default(),
                pruner.prune_renders(&DraftRenderPruneOptions {
                    limit_bytes: 0,
                    ..DraftRenderPruneOptions::default()
                }),
            ] {
                files = files.saturating_add(report.count);
                bytes = bytes.saturating_add(report.bytes);
            }
            clear_dir_files(
                &data_dir.join("cache").join("segments"),
                &mut files,
                &mut bytes,
            );
        }
    }
    (files, bytes)
}

fn resolve_user_path(raw: &str, data_dir: &Path) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return data_dir.to_path_buf();
    }
    if let Some(rest) = trimmed.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(trimmed)
}

#[cfg(test)]
mod tests {
    use super::super::tests::TempDir;
    use super::*;

    #[test]
    fn clear_cache_target_accepts_singular_and_plural_without_wiping_other_caches() {
        let temp = TempDir::new("cache-clear");
        let seg_dir = temp.path.join("cache").join("segments");
        let flow_dir = temp.path.join("cache").join("flow");
        fs::create_dir_all(&seg_dir).expect("create segments");
        fs::create_dir_all(&flow_dir).expect("create flow");
        let seg_file = seg_dir.join("seg-1.ts");
        let flow_file = flow_dir.join("flow-1.mkv");
        fs::write(&seg_file, b"segment-data").expect("write seg");
        fs::write(&flow_file, b"flow-data").expect("write flow");

        // Clearing "frame" (singular) or "frames" (plural) must NOT wipe preview segments.
        let (removed, _) = clear_cache_target(&temp.path, "frame");
        assert!(removed >= 1);
        assert!(!flow_file.exists());
        assert!(seg_file.exists());

        // Clearing "preview" removes segment files.
        let (removed_prev, _) = clear_cache_target(&temp.path, "preview");
        assert_eq!(removed_prev, 1);
        assert!(!seg_file.exists());
    }
}
