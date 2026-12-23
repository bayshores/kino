//! Share links.

use super::*;

/// Makes a share link of the open video.
pub(super) async fn create(ctx: &mut CommandCtx<'_>, role: String, label: String) {
    let Some(pid) = ctx.service.current_project().read() else {
        ctx.fail("Open a project before creating a share link.".to_string());
        return;
    };
    let access_role = match role.trim().to_ascii_lowercase().as_str() {
        "edit" => AccessRole::Edit,
        "comment" => AccessRole::Comment,
        _ => AccessRole::View,
    };
    let clean_label = if label.trim().is_empty() {
        format!("{} link", role_display_label(access_role))
    } else {
        label.trim().chars().take(100).collect()
    };
    match ctx
        .service
        .shares()
        .create(&pid, access_role, &clean_label)
        .await
    {
        Ok(created) => {
            let origin = runtime_origin(&ctx.service.config().data_dir);
            let url = format!("{origin}/s/{}", created.token);
            ctx.state
                .session_share_urls
                .insert(created.grant.id.clone(), url.clone());
            ctx.state.last_created_share_url = Some(url);
            ctx.sync().await;
            ctx.say(format!("Created share link \"{}\".", created.grant.label));
        }
        Err(err) => {
            ctx.fail(format!("Could not create share link: {err}"));
        }
    }
}

/// Takes a share link back.
pub(super) async fn revoke(ctx: &mut CommandCtx<'_>, share_id: String) {
    let Some(pid) = ctx.service.current_project().read() else {
        ctx.fail("No open project for share revocation.".to_string());
        return;
    };
    match ctx.service.shares().revoke(&pid, &share_id).await {
        Ok(_) => {
            ctx.state.session_share_urls.remove(&share_id);
            ctx.sync().await;
            ctx.say("Revoked share link.".to_string());
        }
        Err(err) => {
            ctx.fail(format!("Could not revoke share link: {err}"));
        }
    }
}

/// Keeps the address of a share link an answer made, and shows what changed.
pub(super) async fn keep_allowed(ctx: &mut CommandCtx<'_>) {
    keep_share_links(ctx.service, ctx.state);
    ctx.state.mark_storage_dirty();
    ctx.sync().await;
}

/// Keeps the address of each share link the person allowed for an agent (told once, in memory).
pub(super) fn keep_share_links(service: &AgentService, bridge_state: &mut BridgeRuntimeState) {
    for entry in service.dashboard_state().approvals(None) {
        if entry.kind == "share-link"
            && let Some(link) = service.dashboard_state().take_share_link(&entry.id)
            && let Some(grant) = link
                .url
                .rsplit("/s/")
                .next()
                .and_then(|token| token.split('.').next())
        {
            bridge_state
                .session_share_urls
                .insert(grant.to_string(), link.url.clone());
            bridge_state.last_created_share_url = Some(link.url.clone());
        }
    }
}

fn runtime_origin(data_dir: &Path) -> String {
    read_runtime_file(&data_dir.join("runtime.json"))
        .map(|info| info.origin)
        .unwrap_or_else(|| "http://127.0.0.1".to_string())
}
