//! Comprehensive integration tests for every module in `kino-store`:
//! atomic IO & Unix permissions, reentrant & advisory locks, O_NOFOLLOW history safety,
//! store CRUD / 3-way merge / idempotent receipts / comments, shares & secret redaction,
//! media library & sidecar ref-counted retention, `.kinopiece` ZIP security & round-trip,
//! agent state LRU / event rotation / house memory / taste log, dashboard crash recovery &
//! runtime.json security, and all 5 bounded disk cache pruners.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kino_schema::{
    ApprovalMode, ApprovalPolicy, HISTORY_LIMIT, LayerType, PieceCanvas, PieceKind, PieceMedia,
    create_document, create_layer_with_id, create_scene_with_id,
};
use kino_store::{
    APPROVALS_KEPT, Access, AccessRole, AgentStateStore, ApprovalAnswer, ApprovalDecision,
    ApprovalKindSpec, ApprovalRequest, ApprovedRunReply, CachePruner, CommentActor, CommentPatch,
    CurrentProjectStore, DIR_MODE, DashboardStateStore, DraftRenderPruneOptions, FILE_MODE,
    HouseMemory, HouseMemoryRecord, MAX_ACTIVE_SHARES_PER_PROJECT, MEDIA_SIDECAR_SUFFIXES,
    MediaLibrary, MediaRecord, NewCommentInput, PieceFileLimits, PieceStore, ProjectHistory,
    ProjectStore, ReentrantLock, RenderPruneThrottle, RuntimeInfo, SaveEasingInput, SavePieceInput,
    SaveTextEffectInput, ShareLinkPayload, ShareStore, TasteLog, UpdateProjectOptions, VIA_AUTO,
    author_id_for_key_hash, comment_key_hash, create_operation_request, default_merge_documents,
    family_of, hide_share_secrets, read_runtime_file, render_stem, same_secret, write_atomic,
    write_atomic_fast, write_runtime_file,
};
use serde_json::{Value, json};
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sample_doc(id: &str, name: &str) -> kino_schema::Document {
    let mut doc = create_document();
    doc.id = id.to_string();
    doc.name = name.to_string();
    let mut scene = create_scene_with_id("s1");
    scene.name = "Intro".to_string();
    scene.width = 1920.0;
    scene.height = 1080.0;
    scene.duration = 5.0;
    let mut layer = create_layer_with_id(LayerType::Text, "l1");
    layer.name = "Title".to_string();
    layer.text = "Hello".to_string();
    scene.layers = vec![layer];
    doc.scenes = vec![scene];
    doc
}

#[tokio::test]
async fn atomic_io_permissions_and_reentrant_lock() {
    let temp = TempDir::new("kino-store-atomic");
    let target = temp.0.join("nested").join("data.json");
    let stamp = write_atomic(&target, b"{\"ok\":true}\n").expect("atomic write");
    assert!(stamp.size == 12);

    let file_mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
    assert_eq!(file_mode, FILE_MODE, "file must be 0o600");
    let dir_mode = fs::metadata(target.parent().unwrap())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, DIR_MODE, "parent dir must be 0o700");

    // Fast atomic write preserves 0o600 permissions, atomic replacement, and symlink rejection.
    let fast_target = temp.0.join("fast").join("agent.json");
    let fast_stamp =
        write_atomic_fast(&fast_target, b"{\"turn\":1}\n", FILE_MODE).expect("fast atomic write");
    assert_eq!(fast_stamp.size, 11);
    assert_eq!(
        fs::metadata(&fast_target).unwrap().permissions().mode() & 0o777,
        FILE_MODE
    );
    assert_eq!(
        fs::metadata(fast_target.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        DIR_MODE
    );
    let _ = write_atomic_fast(&fast_target, b"{\"turn\":2}\n", FILE_MODE)
        .expect("fast atomic overwrite");
    assert_eq!(fs::read_to_string(&fast_target).unwrap(), "{\"turn\":2}\n");
    let leftover_tmp = fs::read_dir(fast_target.parent().unwrap())
        .unwrap()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().ends_with(".tmp"));
    assert!(
        !leftover_tmp,
        "no leftover temp files after write_atomic_fast"
    );

    let link_target = temp.0.join("fast").join("link.json");
    std::os::unix::fs::symlink(&fast_target, &link_target).expect("create symlink");
    assert!(
        write_atomic_fast(&link_target, b"nope", FILE_MODE).is_err(),
        "write_atomic_fast must reject symlink target"
    );
    let link_dir = temp.0.join("link-dir");
    std::os::unix::fs::symlink(fast_target.parent().unwrap(), &link_dir).expect("create dir link");
    assert!(
        write_atomic_fast(&link_dir.join("x.json"), b"nope", FILE_MODE).is_err(),
        "write_atomic_fast must reject symlink parent directory"
    );

    // Reentrant lock must not deadlock when called recursively inside the same task.
    let lock = ReentrantLock::for_root(&temp.0, ".store.lock");
    let outer = lock
        .run_locked(|| async {
            assert!(lock.is_held_by_current_task());
            let inner = lock
                .run_locked(|| async {
                    assert!(lock.is_held_by_current_task());
                    42
                })
                .await
                .expect("inner reentrant lock");
            inner + 1
        })
        .await
        .expect("outer lock");
    assert_eq!(outer, 43);
    assert!(!lock.is_held_by_current_task());
}

#[tokio::test]
async fn history_immutability_pruning_and_nofollow_security() {
    let temp = TempDir::new("kino-store-history");
    let history = ProjectHistory::new(temp.0.join("project-history")).expect("new history");
    let hid = Uuid::new_v4().to_string();
    let doc1 = sample_doc("proj-h", "History Test");

    history.write(&hid, 1, &doc1).expect("write rev 1");
    // Immutable: second write to same revision MUST fail.
    assert!(history.write(&hid, 1, &doc1).is_err());

    let loaded = history.read(&hid, 1).expect("read rev 1").expect("present");
    assert_eq!(loaded.id, "proj-h");

    // Check file mode is 0o600 and dir mode is 0o700.
    let rev_path = temp.0.join("project-history").join(&hid).join("1.json");
    assert_eq!(
        fs::metadata(&rev_path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // Symlink attack: replace rev 2 with a symlink to rev 1; both read and write MUST reject it.
    let sym_path = temp.0.join("project-history").join(&hid).join("2.json");
    symlink(&rev_path, &sym_path).expect("create symlink");
    assert!(
        history.read(&hid, 2).is_err(),
        "O_NOFOLLOW must reject symlink on read"
    );
    assert!(
        history.write(&hid, 2, &doc1).is_err(),
        "must reject symlink target on write"
    );
    fs::remove_file(&sym_path).unwrap();

    // Write rev 2 and 3, prune keeping only [2].
    history.write(&hid, 2, &doc1).unwrap();
    history.write(&hid, 3, &doc1).unwrap();
    let removed = history.prune(&hid, &[2]).expect("prune");
    assert_eq!(removed.len(), 2);
    assert!(history.read(&hid, 1).unwrap().is_none());
    assert!(history.read(&hid, 2).unwrap().is_some());
    assert!(history.read(&hid, 3).unwrap().is_none());

    // Remove entire generation.
    assert!(history.remove(&hid).unwrap());
    assert!(history.read(&hid, 2).unwrap().is_none());
}

#[tokio::test]
async fn store_crud_merge_receipts_history_cap_and_comments() {
    let temp = TempDir::new("kino-store-crud");
    let store = ProjectStore::open(&temp.0).expect("open store");

    // Folders CRUD
    let f1 = store.create_folder("Work").await.expect("create folder");
    let f1_renamed = store
        .rename_folder(&f1.id, "Client Work")
        .await
        .expect("rename folder");
    assert_eq!(f1_renamed.name, "Client Work");

    // Create project in folder
    let doc = sample_doc("p1", "Spot A");
    let created = store
        .create_project(doc.clone(), Some(&f1.id))
        .await
        .expect("create project");
    assert_eq!(created.revision, 1);

    // Optimistic concurrency conflict without merge hook
    let mut doc_v2 = created.document.clone();
    doc_v2.scenes[0].layers[0].text = "Updated by A".to_string();
    let r2 = store
        .update_project("p1", doc_v2.clone(), 1, UpdateProjectOptions::default())
        .await
        .expect("rev 2");
    assert_eq!(r2.entry.revision, 2);

    let conflict_err = store
        .update_project("p1", doc_v2.clone(), 1, UpdateProjectOptions::default())
        .await
        .expect_err("stale rev without merge must conflict");
    assert_eq!(conflict_err.code(), "ERR_REVISION_CONFLICT");

    // 3-way merge via wired `kino_ops::merge_documents` when base rev 1 is in history
    let mut ours = created.document.clone();
    ours.name = "Spot A Renamed".to_string(); // Changed name from base; rev 2 changed layer text
    let merged = store
        .update_project("p1", ours, 1, UpdateProjectOptions::with_ops_merge())
        .await
        .expect("3-way merge succeeds");
    assert_eq!(merged.merged, Some(true));
    assert_eq!(merged.conflicts, Some(Vec::new()));
    assert_eq!(merged.entry.revision, 3);
    assert_eq!(merged.entry.document.name, "Spot A Renamed");
    assert_eq!(
        merged.entry.document.scenes[0].layers[0].text,
        "Updated by A"
    );

    // Verify `default_merge_documents` delegates to `kino_ops::merge_documents` with conflict reporting
    let mut c_ours = created.document.clone();
    c_ours.scenes[0].layers[0].text = "Ours Text".to_string();
    let mut c_theirs = created.document.clone();
    c_theirs.scenes[0].layers[0].text = "Theirs Text".to_string();
    let conflict_merge =
        default_merge_documents(&created.document, &c_ours, &c_theirs).expect("conflict merge");
    assert_eq!(
        conflict_merge.document.scenes[0].layers[0].text,
        "Ours Text"
    );
    assert!(
        !conflict_merge.conflicts.is_empty(),
        "concurrent edit to same text field must report conflict"
    );

    // Saving with a request id: a replay answers with the first result and changes nothing
    let ops = json!([{ "op": "set_name", "name": "Spot Idempotent" }]);
    let save = |name: &str, ops: &Value| {
        let mut next = merged.entry.document.clone();
        next.name = name.to_string();
        let options = UpdateProjectOptions {
            request: create_operation_request(Some("req-001"), "owner", 3, ops).unwrap(),
            ..Default::default()
        };
        store.update_project("p1", next, 3, options)
    };
    let first = save("Spot Idempotent", &ops).await.expect("first save");
    assert_eq!(first.entry.revision, 4);
    let replay = save("Never saved", &ops).await.expect("replay");
    assert_eq!(replay.entry.revision, 4);
    assert_eq!(replay.entry.document.name, "Spot Idempotent");

    // The same request id with different ops is refused
    let other_ops = json!([{ "op": "different" }]);
    let reuse_err = save("Other", &other_ops).await.expect_err("id reuse");
    assert_eq!(reuse_err.code(), "ERR_REQUEST_ID_REUSE");

    let mut longer = first.entry.document.clone();
    longer.scenes[0].duration = 6.0;
    store
        .update_project("p1", longer, 4, UpdateProjectOptions::default())
        .await
        .expect("revision 5");

    // Comments CRUD with anonymous author key hash security
    let key_hash = comment_key_hash(Some("0123456789abcdef0123456789abcdef"))
        .unwrap()
        .unwrap();
    let expected_author_id = author_id_for_key_hash("p1", &key_hash);
    let author_actor = CommentActor::with_key_hash(AccessRole::Comment, Some(key_hash.clone()));
    let view_actor = CommentActor::with_key_hash(AccessRole::View, None);
    let other_actor = CommentActor::with_key_hash(
        AccessRole::Comment,
        comment_key_hash(Some("fedcba9876543210fedcba9876543210")).unwrap(),
    );

    // View link cannot post comments
    assert!(
        store
            .add_comment(
                "p1",
                &NewCommentInput {
                    text: "Nope".to_string(),
                    ..Default::default()
                },
                &view_actor,
            )
            .await
            .is_err()
    );

    let root_c = store
        .add_comment(
            "p1",
            &NewCommentInput {
                text: "Fix kerning".to_string(),
                author: Some("Alice".to_string()),
                scene_id: Some("s1".to_string()),
                time: Some(1.2345),
                time_end: Some(2.5),
                layer_id: Some("l1".to_string()),
                x: Some(100.0),
                y: Some(200.0),
                mentions: Some(vec!["Bob".to_string(), "Bob".to_string()]),
                ..Default::default()
            },
            &author_actor,
        )
        .await
        .expect("add comment");
    assert_eq!(
        root_c.author_id.as_deref(),
        Some(expected_author_id.as_str())
    );
    assert!(
        root_c.author_key_hash.is_none(),
        "public comment must strip authorKeyHash"
    );
    assert_eq!(root_c.time, Some(1.235));
    assert_eq!(root_c.mentions, Some(vec!["Bob".to_string()]));

    // Another user cannot edit Alice's text
    assert!(
        store
            .update_comment(
                "p1",
                &root_c.id,
                &CommentPatch {
                    text: Some("Hijack".to_string()),
                    ..Default::default()
                },
                &other_actor,
            )
            .await
            .is_err()
    );

    // Alice can edit her own text + clear placement to whole-video
    let edited_c = store
        .update_comment(
            "p1",
            &root_c.id,
            &CommentPatch {
                text: Some("Fix kerning on headline".to_string()),
                scene_id: Some(None),
                ..Default::default()
            },
            &author_actor,
        )
        .await
        .expect("author edit");
    assert!(edited_c.edited_at.is_some());
    assert!(edited_c.scene_id.is_none());
    assert!(edited_c.time.is_none());

    // Add reply, then deleting root deletes both root and reply
    let reply_c = store
        .add_comment(
            "p1",
            &NewCommentInput {
                text: "On it!".to_string(),
                parent_id: Some(root_c.id.clone()),
                ..Default::default()
            },
            &other_actor,
        )
        .await
        .expect("add reply");
    let deleted_ids = store
        .delete_comment("p1", &root_c.id, &CommentActor::local_owner())
        .await
        .expect("owner delete root");
    assert_eq!(deleted_ids.len(), 2);
    assert!(deleted_ids.contains(&root_c.id));
    assert!(deleted_ids.contains(&reply_c.id));

    // Easings & Text Effects CRUD
    let e = store
        .save_easing(SaveEasingInput {
            name: "Bounce".to_string(),
            easing: json!([0.34, 1.56, 0.64, 1.0]),
            intensity: Some(80),
        })
        .await
        .expect("save easing");
    let e2 = store
        .rename_easing(&e.id, "Pop")
        .await
        .expect("rename easing");
    assert_eq!(e2.name, "Pop");
    store.delete_easing(&e.id).await.expect("delete easing");
    assert!(store.list_easings().await.unwrap().is_empty());

    let te = store
        .save_text_effect(SaveTextEffectInput {
            name: "Fade".to_string(),
            animation: json!({ "kind": "in", "duration": 0.4 }),
            rest: json!({ "opacity": 0 }),
        })
        .await
        .expect("save text effect");
    store.rename_text_effect(&te.id, "Soft Fade").await.unwrap();
    store.delete_text_effect(&te.id).await.unwrap();

    // Trash / restore / delete folder / permanent delete
    let del_folder = store.delete_folder(&f1.id).await.expect("delete folder");
    assert_eq!(del_folder.trashed_project_ids, vec!["p1".to_string()]);
    let trashed = store.list_trashed_projects().await.unwrap();
    assert_eq!(trashed.len(), 1);

    // Restore clears missing folderId
    let restored = store.restore_project("p1").await.expect("restore");
    assert!(restored.folder_id.is_none());
    assert!(restored.trashed_at.is_none());

    // Cannot permanently delete active project
    assert!(store.delete_project_permanent("p1").await.is_err());
    store.trash_project("p1").await.unwrap();
    store.delete_project_permanent("p1").await.unwrap();
    assert!(store.get_project("p1").await.unwrap().is_none());

    // Verify operation request fingerprint helper
    let req = create_operation_request(Some("abc"), "owner", 1, &json!([{"b":2,"a":1}]))
        .unwrap()
        .unwrap();
    let req_reordered = create_operation_request(Some("abc"), "owner", 1, &json!([{"a":1,"b":2}]))
        .unwrap()
        .unwrap();
    assert_eq!(req.fingerprint, req_reordered.fingerprint);

    // Verify HISTORY_LIMIT pruning on many revisions
    let p_hist = store
        .create_project(sample_doc("p-hist", "Many Revs"), None)
        .await
        .unwrap();
    let mut rev = p_hist.revision;
    for step in 0..(HISTORY_LIMIT + 5) {
        let mut d = p_hist.document.clone();
        d.scenes[0].layers[0].text = format!("Step {step}");
        if step == 0 {
            let mut outro = d.scenes[0].clone();
            outro.id = "outro".to_string();
            outro.name = "Outro".to_string();
            for layer in &mut outro.layers {
                layer.id = format!("outro-{}", layer.id);
            }
            d.scenes.push(outro);
        }
        let res = store
            .update_project("p-hist", d, rev, UpdateProjectOptions::default())
            .await
            .unwrap();
        rev = res.entry.revision;
    }
    // The version from just before a scene was deleted stays, also after a fresh read from disk.
    let reopened = ProjectStore::open(&temp.0).unwrap();
    let kept = reopened.get_project_readonly("p-hist").await.unwrap();
    let kept = kept.unwrap().deleted_scenes;
    assert_eq!((kept[0].revision, kept[0].scenes[0].as_str()), (2, "Outro"));
    let before = reopened.get_project_revision("p-hist", 2).await.unwrap();
    assert_eq!(before.unwrap().scenes.len(), 2);
    // Rev 1 should have been pruned; newest archived rev (rev - 1) must exist.
    assert!(
        store
            .get_project_revision("p-hist", 1)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get_project_revision("p-hist", rev - 1)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn shares_auth_caching_limit_redaction_and_single_use_links() {
    let temp = TempDir::new("kino-store-shares");
    let shares = ShareStore::open(&temp.0).expect("open shares");

    let created = shares
        .create("proj-1", AccessRole::Comment, "Client review")
        .await
        .expect("create share");
    assert_eq!(created.grant.role, AccessRole::Comment);
    assert!(created.token.starts_with(&created.grant.id));

    // Verify shares.json has 0o600 permissions and does not contain raw token
    let mode = fs::metadata(shares.path()).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let raw_file = fs::read_to_string(shares.path()).unwrap();
    assert!(!raw_file.contains(&created.token));

    // Authorize works & caches subsequent calls (0 additional parses!)
    let auth1 = shares
        .authorize(&created.token)
        .await
        .unwrap()
        .expect("authorized");
    assert_eq!(auth1.id, created.grant.id);
    let before = shares.counters().snapshot();
    let auth2 = shares
        .authorize(&created.token)
        .await
        .unwrap()
        .expect("cached authorized");
    assert_eq!(auth2.id, created.grant.id);
    assert_eq!(shares.counters().snapshot().delta(&before).share_parses, 0);

    // Wrong secret fails constant-time check
    assert!(!same_secret(&created.token, "wrong-secret"));
    assert!(
        shares
            .authorize("not-a-valid-token")
            .await
            .unwrap()
            .is_none()
    );

    // Redactor tests
    let sample_url = format!("http://127.0.0.1:4781/#share={} ok", created.token);
    assert_eq!(
        hide_share_secrets(&sample_url),
        "http://127.0.0.1:4781/#share=(secret omitted) ok"
    );
    assert_eq!(
        hide_share_secrets(&format!("token {} here", created.token)),
        "token (secret omitted) here"
    );
    let truncated = format!("{}…", &created.token[..50]);
    assert_eq!(hide_share_secrets(&truncated), "(secret omitted)…");
    let benign = format!(
        "file {}.json and {}.thumbnail.png stays",
        created.grant.id, created.grant.id
    );
    assert_eq!(hide_share_secrets(&benign), benign);

    // Single-use in-memory share link map
    shares.pending_links().insert(
        "Q1",
        ShareLinkPayload {
            url: sample_url.clone(),
            desktop_url: None,
        },
    );
    assert_eq!(shares.pending_links().take("Q1").unwrap().url, sample_url);
    assert!(shares.pending_links().take("Q1").is_none());

    // An edit link an older kino saved still opens, as a comment link
    let old = raw_file.replace(r#""role":"comment""#, r#""role":"edit""#);
    assert_ne!(old, raw_file);
    fs::write(shares.path(), old).unwrap();
    let reopened = ShareStore::open(&temp.0).expect("reopen shares");
    let opened = reopened.authorize(&created.token).await.unwrap();
    assert_eq!(opened.expect("still opens").role, AccessRole::Comment);

    // Revoking disables authorization
    shares
        .revoke("proj-1", &created.grant.id)
        .await
        .expect("revoke");
    assert!(shares.authorize(&created.token).await.unwrap().is_none());

    // Max 100 active links per project enforced
    for i in 0..MAX_ACTIVE_SHARES_PER_PROJECT {
        shares
            .create("proj-cap", AccessRole::View, &format!("Link {i}"))
            .await
            .expect("create within cap");
    }
    assert!(
        shares
            .create("proj-cap", AccessRole::View, "Link 101")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn media_retention_sidecars_and_piece_zip_security() {
    let temp = TempDir::new("kino-store-media-pieces");
    let media_root = temp.0.join("media");
    let pieces_dir = temp.0.join("pieces");
    let media = MediaLibrary::open(&media_root).expect("open media");
    let pieces = PieceStore::new(&pieces_dir, &media_root);

    let media_unused = format!("{}.mp4", Uuid::new_v4());
    let media_shared_with_piece = format!("{}.png", Uuid::new_v4());

    // Write binary media + records + all 10 static sidecars + dynamic sidecar + media-frames dir
    fs::write(media.media_path(&media_unused), b"fake-mp4-bytes").unwrap();
    for suffix in MEDIA_SIDECAR_SUFFIXES {
        fs::write(media.sidecar_path(&media_unused, suffix), b"sidecar").unwrap();
    }
    fs::write(media.sidecar_path(&media_unused, ".footage-v2"), b"dyn").unwrap();
    fs::write(media.sidecar_path(&media_unused, ".heroes-v3"), b"dyn").unwrap();
    fs::write(media.sidecar_path(&media_unused, ".music-v1"), b"dyn").unwrap();
    let frames_dir = temp.0.join("media-frames").join(&media_unused);
    fs::create_dir_all(&frames_dir).unwrap();
    fs::write(frames_dir.join("0.png"), b"frame").unwrap();

    media
        .write_record(
            &media_unused,
            &MediaRecord {
                id: media_unused.clone(),
                src: Some(format!("/api/media/{media_unused}")),
                name: Some("clip.mp4".to_string()),
                mime: Some("video/mp4".to_string()),
                size: Some(14),
                project_id: Some("proj-del".to_string()),
                used_in_projects: None,
                extra: BTreeMap::new(),
            },
        )
        .await
        .unwrap();

    fs::write(
        media.media_path(&media_shared_with_piece),
        b"fake-png-bytes",
    )
    .unwrap();
    media
        .write_record(
            &media_shared_with_piece,
            &MediaRecord {
                id: media_shared_with_piece.clone(),
                src: Some(format!("/api/media/{media_shared_with_piece}")),
                name: Some("logo.png".to_string()),
                mime: Some("image/png".to_string()),
                size: Some(14),
                project_id: Some("proj-del".to_string()),
                used_in_projects: None,
                extra: BTreeMap::new(),
            },
        )
        .await
        .unwrap();

    // Save a piece referencing `media_shared_with_piece`
    let saved_piece = pieces
        .save(SavePieceInput {
            name: "Brand Lower Third".to_string(),
            description: "Reusable lower third".to_string(),
            kind: PieceKind::Layers,
            envelope: json!({
                "format": "kino.clipboard",
                "kind": "layers",
                "layers": [],
                "roots": []
            }),
            canvas: PieceCanvas {
                width: 1920.0,
                height: 1080.0,
            },
            length: 2.0,
            layer_names: vec!["Logo".to_string()],
            layer_count: 1,
            media: vec![PieceMedia {
                id: media_shared_with_piece.clone(),
                name: "logo.png".to_string(),
                media_type: "image".to_string(),
                mime: Some("image/png".to_string()),
                extra: BTreeMap::new(),
            }],
            replace: false,
        })
        .expect("save piece");

    // Share link access check: link for "other-proj" cannot use proj-del's media
    let mut doc_with_media = sample_doc("other-proj", "Other");
    doc_with_media.scenes[0].layers[0].src = format!("/api/media/{media_unused}");
    let other_access = Access::for_role(
        AccessRole::Comment,
        Some("other-proj".to_string()),
        Some(Uuid::new_v4().to_string()),
    );
    assert!(
        media
            .assert_media_access(&doc_with_media, &other_access, None)
            .is_err()
    );

    // Delete proj-del: `media_unused` + ALL sidecars + media-frames MUST be removed, while
    // `media_shared_with_piece` MUST be retained because `saved_piece` references it!
    let piece_refs = pieces.media_references().expect("piece refs");
    let removed_ids: BTreeSet<String> = [media_unused.clone(), media_shared_with_piece.clone()]
        .into_iter()
        .collect();
    let release = media
        .release_project_media("proj-del", &removed_ids, &piece_refs)
        .await
        .expect("release media");
    assert_eq!(release.deleted_media_ids, vec![media_unused.clone()]);
    assert!(!media.media_path(&media_unused).exists());
    assert!(!media.record_path(&media_unused).exists());
    for suffix in MEDIA_SIDECAR_SUFFIXES {
        assert!(
            !media.sidecar_path(&media_unused, suffix).exists(),
            "sidecar {suffix} must be deleted"
        );
    }
    assert!(!media.sidecar_path(&media_unused, ".footage-v2").exists());
    assert!(!media.sidecar_path(&media_unused, ".heroes-v3").exists());
    assert!(!media.sidecar_path(&media_unused, ".music-v1").exists());
    assert!(!frames_dir.exists(), "media-frames/<id> must be deleted");

    // Shared piece media kept and updated!
    assert!(media.media_path(&media_shared_with_piece).exists());
    let updated_rec = media
        .read_record(&media_shared_with_piece)
        .unwrap()
        .expect("kept record");
    assert!(updated_rec.project_id.is_none());
    assert_eq!(
        updated_rec.used_in_projects,
        Some(vec![format!("piece:{}", saved_piece.id)])
    );

    // Export `.kinopiece` ZIP, delete local piece + media, and import it back cleanly!
    let export_path = temp.0.join("brand.kinopiece");
    let exported = pieces
        .export_to("Brand Lower Third", &export_path)
        .expect("export piece");
    assert_eq!(exported.media, 1);
    assert!(exported.missing.is_empty());
    // Exporting again to same path must fail (no silent overwrite).
    assert!(pieces.export_to("Brand Lower Third", &export_path).is_err());

    // Import into a brand-new workspace
    let temp2 = TempDir::new("kino-store-pieces-import");
    let media2 = MediaLibrary::open(temp2.0.join("media")).unwrap();
    let pieces2 = PieceStore::new(temp2.0.join("pieces"), temp2.0.join("media"));
    // Each media file is checked before anything is written: a refusal stops the import with
    // the check's sentence, and a passing check's facts go on the file's record.
    let refuse = |id: &str, _: &str, _: &[u8]| -> Result<BTreeMap<String, Value>, String> {
        Err(format!("media/{id} is refused."))
    };
    let refused = pieces2
        .import_checked(&export_path, false, Some(&media2), Some(&refuse))
        .await
        .expect_err("refused");
    assert_eq!(
        refused.to_string(),
        format!("media/{media_shared_with_piece} is refused.")
    );
    assert!(!media2.media_path(&media_shared_with_piece).exists());
    assert!(pieces2.list().unwrap().is_empty());
    let facts = |_: &str, mime: &str, _: &[u8]| -> Result<BTreeMap<String, Value>, String> {
        Ok(BTreeMap::from([("checked".to_string(), json!(mime))]))
    };
    let imported = pieces2
        .import_checked(&export_path, false, Some(&media2), Some(&facts))
        .await
        .expect("import piece");
    let record = media2
        .read_record(&media_shared_with_piece)
        .unwrap()
        .unwrap();
    assert_eq!(record.extra["checked"], json!(record.mime.unwrap()));
    assert_eq!(imported.piece, "Brand Lower Third");
    assert_eq!(imported.media, 1);
    assert_eq!(
        fs::read(media2.media_path(&media_shared_with_piece)).unwrap(),
        b"fake-png-bytes"
    );

    // Security tests on malicious `.kinopiece` ZIP files:
    // 1) Path traversal entry
    let bad_traversal = temp.0.join("traversal.kinopiece");
    {
        let mut z = ZipWriter::new(File::create(&bad_traversal).unwrap());
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        z.start_file("../escape.txt", opts).unwrap();
        z.write_all(b"pwned").unwrap();
        z.finish().unwrap();
    }
    assert!(
        pieces2
            .import_from(&bad_traversal, true, Some(&media2))
            .await
            .is_err()
    );

    // 2) Symlink entry inside ZIP
    let bad_symlink = temp.0.join("symlink.kinopiece");
    {
        let mut z = ZipWriter::new(File::create(&bad_symlink).unwrap());
        let opts = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .unix_permissions(0o120777);
        z.start_file("piece.json", opts).unwrap();
        z.write_all(b"/etc/passwd").unwrap();
        z.finish().unwrap();
    }
    assert!(
        pieces2
            .import_from(&bad_symlink, true, Some(&media2))
            .await
            .is_err()
    );

    // 3) Deflate size cap bomb protection
    let tiny_limits = PieceFileLimits {
        max_media_bytes: 100,
        max_total_bytes: 2048,
        ..Default::default()
    };
    let pieces_strict =
        PieceStore::new(temp2.0.join("pieces-strict"), temp2.0.join("media-strict"))
            .with_limits(tiny_limits);
    let bomb_zip = temp.0.join("bomb.kinopiece");
    {
        let mid = format!("{}.bin", Uuid::new_v4());
        let mut z = ZipWriter::new(File::create(&bomb_zip).unwrap());
        let def = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let pj = json!({
            "format": "kino.piece",
            "version": 1,
            "name": "Bomb",
            "kind": "layers",
            "envelope": { "format": "kino.clipboard", "kind": "layers" },
            "canvas": { "width": 1920, "height": 1080 },
            "files": [{ "id": mid, "name": "huge.bin", "mime": "application/octet-stream" }]
        });
        z.start_file("piece.json", def).unwrap();
        z.write_all(pj.to_string().as_bytes()).unwrap();
        z.start_file(format!("media/{mid}"), def).unwrap();
        z.write_all(&vec![0u8; 4096]).unwrap(); // Deflates small, unpacks > 100 B cap!
        z.finish().unwrap();
    }
    assert!(
        pieces_strict
            .import_from(&bomb_zip, true, None)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn agent_state_lru_rotation_current_house_and_taste() {
    let temp = TempDir::new("kino-store-agent");
    // Use small rotation threshold (10 lines -> keeps 5) to test auto-rotation fast.
    let agent = AgentStateStore::with_max_event_lines(&temp.0, 10);

    // Dirty check: no-op update writes 0 times
    let before = agent.counters().snapshot();
    agent.update("p1", |_| {}).await.unwrap();
    assert_eq!(agent.counters().snapshot().delta(&before).state_writes, 0);

    // Mutating update writes once; subsequent no-op writes 0 times
    agent
        .update("p1", |st| {
            st.notes.push(json!({ "id": "N1", "text": "Keep bold" }));
            st.deck = Some(json!({
                "dealtAt": "2026-12-13T10:00:00.000Z",
                "cards": [{ "tag": "kinetic" }],
                "used": ["kinetic"]
            }));
        })
        .await
        .unwrap();
    let before2 = agent.counters().snapshot();
    agent.update("p1", |_| {}).await.unwrap();
    assert_eq!(agent.counters().snapshot().delta(&before2).state_writes, 0);

    // Recent decks index returns p1 for another project
    let decks = agent.recent_decks("p2", 5).await.unwrap();
    assert_eq!(decks.len(), 1);
    assert_eq!(decks[0].project_id, "p1");
    assert_eq!(decks[0].cards, vec!["kinetic".to_string()]);

    // Event log rotation: write 12 events (> 10), verify file rotates down to <= 7 lines
    for i in 0..12 {
        agent
            .record_event("p1", json!({ "verb": "status", "i": i }))
            .await
            .unwrap();
    }
    let raw_events = fs::read_to_string(agent.events_file_path("p1")).unwrap();
    let line_count = raw_events.lines().count();
    assert!(
        line_count <= 10,
        "event log should have rotated, got {line_count} lines"
    );
    let recent = agent.events("p1", 5).await.unwrap();
    assert_eq!(recent.len(), 5);
    assert_eq!(recent.last().unwrap()["i"], 11);

    // CurrentProjectStore
    let current = CurrentProjectStore::new(temp.0.join("agent"));
    assert!(current.read().is_none());
    current.set(Some("p1".to_string())).unwrap();
    assert_eq!(current.read().as_deref(), Some("p1"));
    current.clear_if("p1").unwrap();
    assert!(current.read().is_none());

    // HouseMemory & family_of
    assert_eq!(family_of("Launch Spot [copy] v2"), "launch spot");
    assert_eq!(family_of("Launch Spot 3"), "launch spot");
    let house = HouseMemory::new(temp.0.join("house"));
    house
        .record(HouseMemoryRecord {
            project_id: "p1".to_string(),
            name: "Launch Spot".to_string(),
            family: String::new(),
            rev: 1,
            sig_version: 1,
            saved_at: String::new(),
            moments: vec![json!({ "scene": "s1", "t": 1.0 })],
            struct_version: None,
            structure: None,
            type_version: None,
            type_sig: None,
            extra: BTreeMap::new(),
        })
        .unwrap();
    house
        .record(HouseMemoryRecord {
            project_id: "p2".to_string(),
            name: "Other Brand".to_string(),
            family: String::new(),
            rev: 1,
            sig_version: 1,
            saved_at: String::new(),
            moments: vec![json!({ "scene": "s1", "t": 0.5 })],
            struct_version: None,
            structure: None,
            type_version: None,
            type_sig: None,
            extra: BTreeMap::new(),
        })
        .unwrap();
    // Asking from a copy of "Launch Spot" excludes p1 (same family) and returns p2
    let others = house.others("p1-copy", Some("Launch Spot [copy]"));
    assert_eq!(others.len(), 1);
    assert_eq!(others[0].project_id, "p2");

    // TasteLog byte cap trim (down to 75% when adding would exceed cap)
    let taste = TasteLog::with_max_bytes(temp.0.join("taste"), 200);
    for i in 0..10 {
        assert!(
            taste
                .append(&json!({ "v": 1, "round": format!("r{i}"), "pick": "a" }))
                .await
                .unwrap()
        );
    }
    let taste_size = fs::metadata(taste.file()).unwrap().len();
    assert!(taste_size <= 200, "taste log exceeded cap: {taste_size}");
    let kept = fs::read_to_string(taste.file()).unwrap();
    let newest: Value = serde_json::from_str(kept.lines().last().unwrap()).unwrap();
    assert_eq!(newest["round"], "r9");

    // Remove cleans up agent state & events
    agent.remove("p1").await.unwrap();
    assert!(!agent.state_file_path("p1").exists());
    assert!(!agent.events_file_path("p1").exists());
}

#[tokio::test]
async fn dashboard_forgiving_load_crash_recovery_share_redaction_and_runtime_file() {
    let temp = TempDir::new("kino-store-dashboard");
    let agent_dir = temp.0.join("agent");
    fs::create_dir_all(&agent_dir).unwrap();

    // Seed dashboard.json with: one bad setting, one valid setting, a mid-flight allowed approval
    // with result=null (simulating crash), and active hold.
    let crashed_json = json!({
        "settings": {
            "channels": true,
            "bogusSection": 123,
            "approvals": { "share-link": "ask", "unknown-kind": "allow" }
        },
        "approvals": [{
            "id": "Q7",
            "kind": "final-render",
            "kinds": ["final-render"],
            "projectId": "p1",
            "verb": "render",
            "match": "[\"render\",{}]",
            "client": "claude",
            "agent": null,
            "summary": "Final render",
            "status": "allowed",
            "resend": false,
            "createdAt": "2026-12-13T10:00:00.000Z",
            "answeredAt": "2026-12-13T10:00:05.000Z",
            "note": "",
            "result": null
        }],
        "nextApproval": 3,
        "hold": { "on": true, "since": "2026-12-13T09:00:00.000Z", "note": "Reviewing" }
    });
    fs::write(
        agent_dir.join("dashboard.json"),
        serde_json::to_vec(&crashed_json).unwrap(),
    )
    .unwrap();

    let dash = DashboardStateStore::open(&agent_dir).expect("open dashboard");
    assert!(dash.settings().channels);
    assert!(
        !dash.dropped_settings_warnings().is_empty(),
        "unknown settings must be reported as dropped"
    );
    assert_eq!(dash.recovered_approval_count(), 1);
    let q7 = dash.get_approval("Q7").expect("Q7 exists");
    assert!(q7.result.as_ref().unwrap().is_error);
    assert!(dash.hold().on);

    // Next approval ID must be Q8 (> highest Q7, never reuses <= 7)
    let req = dash
        .request_approval(ApprovalRequest {
            nobody: None,
            kinds: vec![ApprovalKindSpec {
                kind: "share-link".to_string(),
                summary: "Create share link".to_string(),
                targets: None,
                spec: None,
            }],
            project_id: Some("p1".to_string()),
            verb: "manage".to_string(),
            input: json!({ "resource": "shares", "action": "create" }),
            client: Some("agy".to_string()),
            agent: None,
            rev: None,
        })
        .await
        .expect("request approval");
    let q_id = match req {
        kino_store::ApprovalDecision::Pending { id, .. } => id,
        other => panic!("expected pending, got {other:?}"),
    };
    assert_eq!(q_id, "Q8");

    // Answer share-link approval: secret URL stays in memory for ONE take_share_link, redacted on disk!
    let secret_url = format!(
        "http://127.0.0.1:4781/#share={}.{}",
        Uuid::new_v4(),
        kino_store::random_token_secret_43()
    );
    let url_clone = secret_url.clone();
    let answered = dash
        .answer_approval(
            &q_id,
            ApprovalAnswer {
                decision: "allow".to_string(),
                always: true,
                note: "ok".to_string(),
                via: "dashboard".to_string(),
                words: String::new(),
            },
            |_approval| async move {
                ApprovedRunReply {
                    text: format!("Created {url_clone}"),
                    is_error: false,
                    job: None,
                    share_link: Some(ShareLinkPayload {
                        url: url_clone,
                        desktop_url: None,
                    }),
                }
            },
        )
        .await
        .expect("answer approval");
    assert_eq!(
        answered.result.as_ref().unwrap().text,
        kino_store::SHARE_LINK_RESULT
    );
    assert_eq!(
        dash.settings().approvals.get("share-link"),
        Some(&ApprovalPolicy::Allow)
    );
    let persisted_text = fs::read_to_string(agent_dir.join("dashboard.json")).unwrap();
    assert!(!persisted_text.contains(&secret_url));

    // Single-consumption share link handoff
    assert_eq!(dash.take_share_link(&q_id).unwrap().url, secret_url);
    assert!(dash.take_share_link(&q_id).is_none());

    // Two processes on one file (the app and an agent's `kino mcp`): each reads the other's
    // change, and a save never puts an older copy back over it.
    let agent = DashboardStateStore::open(&agent_dir).expect("second process");
    agent.set_hold(false, "").await.expect("release hold");
    assert!(!dash.hold().on);
    let mut changed = dash.settings();
    changed.channels = false;
    dash.replace_settings(changed).await.expect("save settings");
    assert!(!agent.settings().channels);
    let on_disk = DashboardStateStore::open(&agent_dir).expect("reopen");
    assert!(!on_disk.hold().on && !on_disk.settings().channels);

    // Event replay
    let ev = dash.publish(json!({ "type": "ping" }), true);
    let replayed = dash.replay(0, &dash.boot_id()).unwrap();
    assert_eq!(replayed.last().unwrap().seq, ev.seq);

    // Runtime file security checks
    let runtime_path = temp.0.join("runtime.json");
    let token = "a".repeat(64);
    let info = RuntimeInfo {
        version: 1,
        origin: "http://127.0.0.1:4781".to_string(),
        owner_token: token.clone(),
        pid: Some(std::process::id()),
    };
    write_runtime_file(&runtime_path, &info).expect("write runtime.json");
    assert_eq!(read_runtime_file(&runtime_path), Some(info.clone()));

    // Non-loopback origin rejected on write
    let bad_origin = RuntimeInfo {
        version: 1,
        origin: "http://192.168.1.5:4781".to_string(),
        owner_token: token,
        pid: None,
    };
    assert!(write_runtime_file(&temp.0.join("bad-runtime.json"), &bad_origin).is_err());

    // World-readable permissions (0o644) rejected on read!
    fs::set_permissions(&runtime_path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(read_runtime_file(&runtime_path).is_none());

    // Symlink rejected on read!
    fs::set_permissions(&runtime_path, fs::Permissions::from_mode(0o600)).unwrap();
    let sym_runtime = temp.0.join("runtime-sym.json");
    symlink(&runtime_path, &sym_runtime).unwrap();
    assert!(read_runtime_file(&sym_runtime).is_none());
}

fn write_sized_file_with_age(path: &Path, size: usize, age_secs: u64) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
    fs::write(path, vec![0x55u8; size]).unwrap();
    // Set explicit past mtime via File::set_modified (std in Rust 1.75+).
    let target_time = SystemTime::now() - Duration::from_secs(age_secs);
    let f = fs::OpenOptions::new().write(true).open(path).unwrap();
    f.set_modified(target_time).unwrap();
}

#[test]
fn pruners_cover_all_five_bounded_disk_caches() {
    let temp = TempDir::new("kino-store-pruner");
    let pruner = CachePruner::new(&temp.0);

    // 1. agent/renders (preserves finals, newest draft per project, active jobs, custom out)
    assert_eq!(
        render_stem(Path::new("spot-r3-draft-R1.credits.json")),
        "spot-r3-draft-R1"
    );
    let proj_renders = pruner.renders_dir().join("p1");
    // As kino names them now, and one from when each project had a folder.
    let here = pruner.renders_dir();
    let old_draft = here.join("my-spot-r1-draft-R-0123456789.mp4");
    let old_draft_srt = here.join("my-spot-r1-draft-R-0123456789.srt");
    let busy_draft = proj_renders.join("spot-r2-draft-R2.mp4");
    let newest_draft = here.join("my-spot-r3-draft-R-9b8b10fe3a.mp4");
    let final_render = here.join("my-spot-r1-final-R-4c4c4c4c4c.mp4");
    let custom_out = temp.0.join("custom-out").join("spot-r1-draft-R9.mp4");

    write_sized_file_with_age(&old_draft, 500, 300);
    write_sized_file_with_age(&old_draft_srt, 100, 300);
    write_sized_file_with_age(&busy_draft, 500, 200);
    write_sized_file_with_age(&newest_draft, 500, 10);
    write_sized_file_with_age(&final_render, 1000, 400);
    write_sized_file_with_age(&custom_out, 1000, 500);

    let mut busy = HashSet::new();
    busy.insert("R2".to_string());
    let opts = DraftRenderPruneOptions {
        limit_bytes: 1000,
        known_qualities: HashMap::new(),
        busy_jobs: busy,
    };

    let throttle = RenderPruneThrottle::new(60_000);
    let first = throttle
        .maybe_prune(&pruner.renders_dir(), &opts, 1_000_000)
        .expect("first prune runs");
    assert_eq!(first.count, 1);
    assert_eq!(first.bytes, 600); // 500 mp4 + 100 srt
    assert!(!old_draft.exists());
    assert!(!old_draft_srt.exists());
    assert!(busy_draft.exists(), "busy job preserved");
    assert!(newest_draft.exists(), "newest draft preserved");
    assert!(final_render.exists(), "final render preserved");
    assert!(
        custom_out.exists(),
        "custom out outside renders dir preserved"
    );

    // Throttled within 1 minute!
    assert!(
        throttle
            .maybe_prune(&pruner.renders_dir(), &opts, 1_030_000)
            .is_none()
    );
    // Allowed after 1 minute!
    assert!(
        throttle
            .maybe_prune(&pruner.renders_dir(), &opts, 1_060_000)
            .is_some()
    );

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;

    // 2. cache/flow (.mkv)
    write_sized_file_with_age(&pruner.flow_dir().join("old.mkv"), 500, 7200);
    write_sized_file_with_age(&pruner.flow_dir().join("new.mkv"), 500, 10);
    let flow_rep = pruner
        .prune_flow(Some(600), Some(60 * 60 * 1000), now_ms)
        .unwrap();
    assert_eq!(flow_rep.count, 1);
    assert!(!pruner.flow_dir().join("old.mkv").exists());
    assert!(pruner.flow_dir().join("new.mkv").exists());

    // 3. cache/check-proxy (.mp4)
    write_sized_file_with_age(&pruner.check_proxy_dir().join("old.mp4"), 500, 1200);
    write_sized_file_with_age(&pruner.check_proxy_dir().join("new.mp4"), 500, 10);
    let proxy_rep = pruner
        .prune_check_proxy(Some(600), Some(10 * 60 * 1000), now_ms)
        .unwrap();
    assert_eq!(proxy_rep.count, 1);
    assert!(!pruner.check_proxy_dir().join("old.mp4").exists());
    assert!(pruner.check_proxy_dir().join("new.mp4").exists());

    // 4. cache/look (.png, supports both flat and nested project folders)
    write_sized_file_with_age(&pruner.look_dir().join("p1").join("old.png"), 500, 1200);
    write_sized_file_with_age(&pruner.look_dir().join("p2").join("new.png"), 500, 10);
    let look_rep = pruner
        .prune_look(Some(600), Some(10 * 60 * 1000), now_ms)
        .unwrap();
    assert_eq!(look_rep.count, 1);
    assert!(!pruner.look_dir().join("p1").join("old.png").exists());
    assert!(pruner.look_dir().join("p2").join("new.png").exists());

    // 5. cache/posters (.jpg, keep_ms = 0)
    write_sized_file_with_age(&pruner.posters_dir().join("old.jpg"), 500, 60);
    write_sized_file_with_age(&pruner.posters_dir().join("new.jpg"), 500, 5);
    let poster_rep = pruner.prune_posters(Some(600), now_ms).unwrap();
    assert_eq!(poster_rep.count, 1);
    assert!(!pruner.posters_dir().join("old.jpg").exists());
    assert!(pruner.posters_dir().join("new.jpg").exists());
}

#[tokio::test]
async fn auto_mode_allows_covered_kinds_on_record_and_asks_for_the_rest() {
    let temp = TempDir::new("kino-store-auto");
    let dash = DashboardStateStore::open(temp.0.join("agent")).expect("open");
    let request = |kinds: &[&str], verb: &str, input: Value| ApprovalRequest {
        nobody: None,
        kinds: (kinds.iter())
            .map(|kind| ApprovalKindSpec {
                kind: kind.to_string(),
                summary: format!("do {kind}"),
                targets: None,
                spec: None,
            })
            .collect(),
        project_id: Some("p1".to_string()),
        verb: verb.to_string(),
        input,
        client: None,
        agent: None,
        rev: None,
    };
    let render = |kinds: &[&str]| request(kinds, "render", json!({ "quality": "final" }));
    let import = || request(&["large-import"], "project", json!({ "action": "import" }));
    let pending = |decision: ApprovalDecision| match decision {
        ApprovalDecision::Pending { id, .. } => id,
        other => panic!("expected pending, got {other:?}"),
    };
    let set_mode = async |mode: ApprovalMode| {
        let mut settings = dash.settings();
        settings.approval_mode = mode;
        dash.replace_settings(settings).await.expect("mode");
    };
    let by_auto = |answer: &str| ApprovalAnswer {
        decision: answer.to_string(),
        always: true,
        note: String::new(),
        via: VIA_AUTO.to_string(),
        words: String::new(),
    };
    let not_run = |_| async { panic!("nothing runs") };

    // Ask mode asks, and an answer that claims to come from Auto mode is refused.
    let asked = pending(
        dash.request_approval(render(&["final-render"]))
            .await
            .unwrap(),
    );
    let refused = dash
        .answer_approval(&asked, by_auto("allow"), not_run)
        .await;
    assert!(refused.is_err());

    // Auto mode lets the same call go on, on a record that is not the person's answer.
    set_mode(ApprovalMode::Auto).await;
    let allowed = dash.request_approval(render(&["final-render"])).await;
    let Ok(ApprovalDecision::Allowed { id: Some(id) }) = allowed else {
        panic!("expected allowed on record, got {allowed:?}");
    };
    let record = dash.get_approval(&id).expect("record");
    assert_eq!(record.status, "allowed");
    assert_eq!(record.via.as_deref(), Some(VIA_AUTO));
    assert!(record.result.is_some() && record.always.is_none());
    assert_eq!(dash.get_approval(&asked).unwrap().status, "replaced");

    // A share link always asks.
    let share = request(&["share-link"], "project", json!({ "action": "share" }));
    pending(dash.request_approval(share).await.unwrap());

    // One covered and one uncovered kind: it asks, for the uncovered one only.
    let mixed = render(&["final-render", "overwrite-export"]);
    let mixed = pending(dash.request_approval(mixed).await.unwrap());
    assert_eq!(
        dash.get_approval(&mixed).unwrap().kinds,
        ["overwrite-export"]
    );
    let refused = dash
        .answer_approval(&mixed, by_auto("allow"), not_run)
        .await;
    assert!(refused.is_err());

    // "Never" still refuses.
    let mut never = dash.settings();
    (never.approvals).insert("final-render".to_string(), ApprovalPolicy::Deny);
    dash.replace_settings(never).await.unwrap();
    assert!(matches!(
        dash.request_approval(render(&["final-render"])).await,
        Ok(ApprovalDecision::Denied { .. })
    ));

    // An import Auto mode allowed is spent: back in Ask mode the same import asks again.
    let allowed = dash.request_approval(import()).await;
    assert!(matches!(allowed, Ok(ApprovalDecision::Allowed { .. })));
    set_mode(ApprovalMode::Ask).await;
    pending(dash.request_approval(import()).await.unwrap());

    // Many records never push out a question that waits.
    set_mode(ApprovalMode::Auto).await;
    for n in 0..=APPROVALS_KEPT {
        let scene = request(&["delete-scene"], "edit", json!({ "n": n }));
        dash.request_approval(scene).await.unwrap();
    }
    assert_eq!(dash.approvals(None).len(), APPROVALS_KEPT);
    assert_eq!(dash.get_approval(&mixed).unwrap().status, "pending");

    // An answer that cannot be saved (a folder in the place of the file) changes nothing: the
    // question still waits, and "always" made no rule.
    let file = temp.0.join("agent").join("dashboard.json");
    fs::remove_file(&file).unwrap();
    fs::create_dir_all(file.join("full")).unwrap();
    let always = ApprovalAnswer {
        via: "dashboard".to_string(),
        ..by_auto("allow")
    };
    let failed = dash.answer_approval(&mixed, always, not_run).await;
    assert_eq!(failed.unwrap_err().status(), 500);
    assert_eq!(dash.get_approval(&mixed).unwrap().status, "pending");
    let rule = dash.settings().policy_for("overwrite-export");
    assert_eq!(rule, ApprovalPolicy::Ask);
}

/// A yes to filming holds for the same things in the same project until a later no or a Never, and
/// "always" never makes a rule for a kind that always asks.
#[tokio::test]
async fn a_yes_is_remembered_for_the_same_targets_and_a_risky_button_always_asks() {
    let temp = TempDir::new("kino-store-film");
    let dash = DashboardStateStore::open(temp.0.join("agent")).expect("open");
    let list = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    let answer = async |kind: &str, targets: &[&str], decision: &str| {
        let asked = dash
            .request_approval(ApprovalRequest {
                nobody: None,
                kinds: vec![ApprovalKindSpec {
                    kind: kind.to_string(),
                    summary: "recording".to_string(),
                    targets: Some(list(targets)),
                    spec: None,
                }],
                project_id: Some("p1".to_string()),
                verb: "project".to_string(),
                input: json!({ "action": "record", "targets": targets }),
                client: None,
                agent: None,
                rev: None,
            })
            .await;
        let Ok(ApprovalDecision::Pending { id, .. }) = asked else {
            panic!("expected a question, got {asked:?}");
        };
        let said = ApprovalAnswer {
            decision: decision.to_string(),
            always: kind == "film-risky",
            note: String::new(),
            via: "dashboard".to_string(),
            words: String::new(),
        };
        let ran = |_| async {
            ApprovedRunReply {
                text: "recording".to_string(),
                is_error: false,
                job: None,
                share_link: None,
            }
        };
        dash.answer_approval(&id, said, ran).await.expect("answer");
        // Answers are ordered by their time, kept in milliseconds.
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    };
    let allowed =
        |project: &str, targets: &[&str]| dash.person_allowed(project, "film-app", &list(targets));
    assert!(!allowed("p1", &["app:notes"]));
    answer("film-app", &["app:notes"], "allow").await;
    assert!(allowed("p1", &["app:notes"]));
    assert!(!allowed("p1", &["app:notes", "mic"]) && !allowed("p1", &["app:mail"]));
    assert!(!allowed("p2", &["app:notes"]), "each video asks once");
    // A no to another app leaves it; a later no to the window ends it, also with more in it.
    answer("film-app", &["app:mail", "mic"], "deny").await;
    assert!(allowed("p1", &["app:notes"]));
    for no in [&["app:notes"][..], &["app:notes", "mic"]] {
        answer("film-app", no, "deny").await;
        assert!(!allowed("p1", &["app:notes"]));
        answer("film-app", &["app:notes"], "allow").await;
        assert!(allowed("p1", &["app:notes"]));
    }

    // Never ends the yes: back at Ask, it asks again, also after a restart.
    for rule in [ApprovalPolicy::Deny, ApprovalPolicy::Ask] {
        dash.change_settings(|s| {
            s.approvals.insert("film-app".to_string(), rule);
        })
        .await
        .expect("rule");
    }
    assert!(!allowed("p1", &["app:notes"]));
    let reopened = DashboardStateStore::open(temp.0.join("agent")).expect("reopen");
    assert!(!reopened.person_allowed("p1", "film-app", &list(&["app:notes"])));

    // One question at a time for a picture: the microphone added takes the place of the first.
    let ask = async |targets: &[&str], seconds: u32| {
        let kinds = vec![ApprovalKindSpec {
            kind: "film-app".to_string(),
            summary: "recording".to_string(),
            targets: Some(list(targets)),
            spec: Some(json!({ "seconds": seconds })),
        }];
        let asked = dash.request_approval(ApprovalRequest {
            nobody: None,
            kinds,
            project_id: Some("p1".to_string()),
            verb: "project".to_string(),
            input: json!({ "action": "record", "seconds": seconds }),
            client: None,
            agent: None,
            rev: None,
        });
        match asked.await {
            Ok(ApprovalDecision::Pending { id, .. }) => id,
            other => panic!("expected a question, got {other:?}"),
        }
    };
    let first = ask(&["app:notes"], 60).await;
    assert_eq!(ask(&["app:notes"], 30).await, first);
    let says = dash.get_approval(&first).unwrap().spec;
    assert_eq!(says, Some(json!({ "seconds": 30 })));
    let with_mic = ask(&["app:notes", "mic"], 30).await;
    assert_ne!(with_mic, first);
    assert_eq!(dash.get_approval(&first).unwrap().status, "replaced");
    assert_ne!(ask(&["app:mail"], 30).await, with_mic);
    assert_eq!(dash.pending_count(), 2);

    // One yes to a risky button is one press, also with "always" and after a restart.
    let button = list(&["button:pay"]);
    for _ in 0..2 {
        assert!(!dash.person_allowed("p1", "film-risky", &button));
        assert!(
            !dash
                .spend_yes("p1", "film-risky", "button:pay")
                .await
                .unwrap()
        );
        answer("film-risky", &["button:pay"], "allow").await;
        assert!(dash.person_allowed("p1", "film-risky", &button));
        let reopened = DashboardStateStore::open(temp.0.join("agent")).expect("reopen");
        assert!(
            reopened
                .spend_yes("p1", "film-risky", "button:pay")
                .await
                .unwrap()
        );
    }
    // Stop while a page was filmed: that video asks again, whatever the rule. A yes ends that.
    let films = async |project: &str, kind: &str, target: &str| {
        let kinds = vec![ApprovalKindSpec {
            kind: kind.to_string(),
            summary: "filming".to_string(),
            targets: Some(list(&[target])),
            spec: None,
        }];
        let asked = dash.request_approval(ApprovalRequest {
            nobody: None,
            kinds,
            project_id: Some(project.to_string()),
            verb: "project".to_string(),
            input: json!({ "action": "record" }),
            client: None,
            agent: None,
            rev: None,
        });
        match asked.await.expect("asked") {
            ApprovalDecision::Pending { .. } => "asks",
            _ => "goes on",
        }
    };
    let site = async |project: &str| films(project, "film-site", "site:a").await;
    answer("film-site", &["site:b"], "allow").await;
    dash.change_settings(|s| {
        (s.approvals).insert("film-site".to_string(), ApprovalPolicy::Allow);
    })
    .await
    .expect("rule");
    assert_eq!(site("p1").await, "goes on");
    dash.stop_filming("p1").await.expect("stop");
    assert!(!dash.person_allowed("p1", "film-site", &list(&["site:b"])));
    let reopened = DashboardStateStore::open(temp.0.join("agent")).expect("reopen");
    assert!(reopened.filming_stopped("p1") && !reopened.filming_stopped("p2"));
    assert_eq!((site("p1").await, site("p2").await), ("asks", "goes on"));
    answer("film-site", &["site:a"], "allow").await;
    assert!(!dash.filming_stopped("p1"));

    // Clicking in an app asks by itself, whatever the rule for recording it. Stop ends that yes.
    answer("film-app", &["app:mail"], "allow").await;
    dash.change_settings(|s| {
        (s.approvals).insert("film-app".to_string(), ApprovalPolicy::Allow);
    })
    .await
    .expect("rule");
    assert_eq!(films("p1", "film-app", "app:web").await, "goes on");
    assert_eq!(films("p1", "film-app", "drive:mail").await, "asks");
    let drives = || dash.person_allowed("p1", "film-app", &list(&["drive:mail"]));
    assert!(!drives());
    answer("film-app", &["drive:mail"], "allow").await;
    assert!(drives());
    dash.stop_filming("p1").await.expect("stop");
    assert!(!drives());

    // What they ask for in the app is a yes with no question. It answers one that waits, ends the
    // stop, and is refused when their own rule is Never.
    let film = |target: &str| ApprovalKindSpec {
        kind: "film-site".to_string(),
        summary: "filming".to_string(),
        targets: Some(list(&[target])),
        spec: None,
    };
    assert_eq!(site("p1").await, "asks");
    let waiting = dash.pending_count();
    let yes = dash
        .film_by_person("p1", film("site:a"))
        .await
        .expect("yes");
    assert_eq!(dash.pending_count(), waiting - 1);
    let saved = dash.get_approval(&yes.id).expect("saved");
    assert_eq!(
        (saved.status.as_str(), saved.via.as_deref()),
        ("allowed", Some("dashboard"))
    );
    let other = dash
        .film_by_person("p1", film("site:c"))
        .await
        .expect("yes");
    assert_ne!(other.id, yes.id);
    let reopened = DashboardStateStore::open(temp.0.join("agent")).expect("reopen");
    assert!(!reopened.filming_stopped("p1"));
    for target in ["site:a", "site:c"] {
        assert!(reopened.person_allowed("p1", "film-site", &list(&[target])));
    }
    dash.change_settings(|s| {
        (s.approvals).insert("film-site".to_string(), ApprovalPolicy::Deny);
    })
    .await
    .expect("rule");
    let no = dash.film_by_person("p1", film("site:d")).await;
    assert!(no.expect_err("never").to_string().contains("Settings"));

    let rule = dash.settings().approvals.get("film-risky").copied();
    assert_ne!(rule, Some(ApprovalPolicy::Allow));
}

#[tokio::test]
async fn concurrent_store_mutations_serialize_with_sibling_lock() {
    let temp = TempDir::new("kino-store-concurrent");
    let store = ProjectStore::open(&temp.0).expect("open store");

    let mut handles = Vec::new();
    for i in 0..10 {
        let s = store.clone();
        handles.push(tokio::spawn(async move {
            let doc = sample_doc(&format!("conc-{i}"), &format!("Concurrent {i}"));
            s.create_project(doc, None)
                .await
                .expect("concurrent create");
        }));
    }
    for h in handles {
        h.await.expect("join task");
    }

    let projects = store.list_projects().await.expect("list after concurrent");
    assert_eq!(projects.len(), 10, "all 10 concurrent creates must survive");

    // Sibling `.store.lock` exists and no `.tmp` files remain.
    assert!(temp.0.join(".store.lock").exists());
    let leftovers: Vec<_> = fs::read_dir(&temp.0)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "no temp files should remain");
}

#[tokio::test]
async fn list_projects_returns_most_recently_updated_first() {
    let temp = TempDir::new("kino-store-recent-order");
    let store = ProjectStore::open(&temp.0).expect("open store");

    let first = store
        .create_project(sample_doc("p-old", "Oldest"), None)
        .await
        .expect("create oldest");
    tokio::time::sleep(std::time::Duration::from_millis(12)).await;
    let second = store
        .create_project(sample_doc("p-mid", "Middle"), None)
        .await
        .expect("create middle");
    tokio::time::sleep(std::time::Duration::from_millis(12)).await;
    let third = store
        .create_project(sample_doc("p-new", "Newest"), None)
        .await
        .expect("create newest");

    let listed = store.list_projects().await.expect("list newest first");
    let ids: Vec<&str> = listed.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            third.document.id.as_str(),
            second.document.id.as_str(),
            first.document.id.as_str()
        ],
        "newly created projects must appear first"
    );

    // Updating the oldest project bumps it back to the top of the recent list.
    tokio::time::sleep(std::time::Duration::from_millis(12)).await;
    let mut updated_doc = first.document.clone();
    updated_doc.name = "Oldest Revisited".to_string();
    store
        .update_project(
            &first.document.id,
            updated_doc,
            first.revision,
            UpdateProjectOptions::default(),
        )
        .await
        .expect("update oldest");

    let after_edit = store.list_projects().await.expect("list after edit");
    let after_ids: Vec<&str> = after_edit.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(
        after_ids,
        vec![
            first.document.id.as_str(),
            third.document.id.as_str(),
            second.document.id.as_str()
        ],
        "recently edited project must move to the front"
    );
}

#[tokio::test]
async fn document_media_ids_extracts_all_sources_and_derived_media_carry_drop() {
    let temp = TempDir::new("kino-store-media-extract");
    let media_root = temp.0.join("media");
    let lib = MediaLibrary::open(&media_root).expect("open media");

    let img_id = format!("{}.png", Uuid::new_v4());
    let font_id = format!("{}.woff2", Uuid::new_v4());
    let range_font_id = format!("{}.otf", Uuid::new_v4());
    let lut_id = format!("{}.cube", Uuid::new_v4());
    let override_id = format!("{}.jpg", Uuid::new_v4());
    let gif_id = format!("{}.gif", Uuid::new_v4());

    let mut doc = sample_doc("media-doc", "Media Doc");
    let layer = &mut doc.scenes[0].layers[0];
    layer.src = format!("/api/media/{img_id}?share=abc123");
    layer.font_source = format!("/api/media/{font_id}");
    layer.text_style_ranges = Some(vec![kino_schema::TextStyleRange {
        start: 0,
        end: 5,
        style: kino_schema::TextRangeStyle {
            font_source: Some(format!("/api/media/{range_font_id}")),
            ..Default::default()
        },
    }]);
    layer.animations.push(
        serde_json::from_value(json!({
            "kind": "effect", "id": "lut", "name": "LUT", "effect": "lut", "start": 0,
            "duration": 1, "easing": "linear", "to": { "lut": format!("/api/media/{lut_id}") }
        }))
        .expect("an effect animation"),
    );
    let mut ov_fields = BTreeMap::new();
    ov_fields.insert(
        "src".to_string(),
        json!(format!("/api/media/{override_id}")),
    );
    let mut ov_map = BTreeMap::new();
    ov_map.insert("child-1".to_string(), ov_fields);
    layer.component_overrides = Some(ov_map);

    let mut gif_layer = create_layer_with_id(LayerType::Image, "gif-l");
    gif_layer.src = format!("/api/media/{gif_id}/frames/12.png?decoder=2&share=tok");
    doc.scenes[0].layers.push(gif_layer);

    let ids = kino_store::document_media_ids(&doc);
    for expected in [
        &img_id,
        &font_id,
        &range_font_id,
        &lut_id,
        &override_id,
        &gif_id,
    ] {
        assert!(
            ids.contains(expected),
            "missing extracted media ID {expected}"
        );
    }

    // Carry knowledge & drop_made_media
    let src_id = format!("{}.mp4", Uuid::new_v4());
    let dst_id = format!("{}.mp4", Uuid::new_v4());
    fs::write(lib.media_path(&src_id), b"src").unwrap();
    fs::write(lib.sidecar_path(&src_id, ".people-v1"), b"faces").unwrap();
    fs::write(lib.sidecar_path(&src_id, ".words-base"), b"words").unwrap();
    fs::write(lib.sidecar_path(&src_id, ".peaks"), b"audio").unwrap();
    let mut extra = BTreeMap::new();
    extra.insert("busy".to_string(), json!(0.4));
    lib.write_record(
        &src_id,
        &MediaRecord {
            id: src_id.clone(),
            src: None,
            name: Some("src.mp4".to_string()),
            mime: Some("video/mp4".to_string()),
            size: Some(3),
            project_id: None,
            used_in_projects: None,
            extra,
        },
    )
    .await
    .unwrap();

    let carried = lib
        .carry_knowledge(
            &src_id,
            &dst_id,
            kino_store::CarryHolds {
                picture: true,
                language: false,
                words: true,
            },
        )
        .expect("carry knowledge");
    assert!(carried.sidecars.contains(&"people-v1".to_string()));
    assert!(carried.sidecars.contains(&"words-base".to_string()));
    assert!(!carried.sidecars.contains(&"peaks".to_string()));
    assert_eq!(carried.record_fields.get("busy"), Some(&json!(0.4)));

    let dropped = lib
        .drop_made_media(std::slice::from_ref(&src_id))
        .expect("drop");
    assert_eq!(dropped, vec![src_id.clone()]);
    assert!(!lib.media_path(&src_id).exists());
    assert!(!lib.sidecar_path(&src_id, ".people-v1").exists());
}

#[tokio::test]
async fn piece_zip_rejects_over_400_media_and_agent_rebuilds_corrupt_recent_decks() {
    let temp = TempDir::new("kino-store-edge-caps");

    // 1. Piece ZIP with 401 media entries MUST be rejected.
    let pieces = PieceStore::new(temp.0.join("pieces"), temp.0.join("media"));
    let over_cap_zip = temp.0.join("too-many.kinopiece");
    {
        let mut z = ZipWriter::new(File::create(&over_cap_zip).unwrap());
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let pj = json!({
            "format": "kino.piece",
            "version": 1,
            "name": "Huge",
            "kind": "layers",
            "envelope": { "format": "kino.clipboard", "kind": "layers" },
            "canvas": { "width": 1920, "height": 1080 },
            "files": []
        });
        z.start_file("piece.json", opts).unwrap();
        z.write_all(pj.to_string().as_bytes()).unwrap();
        for i in 0..401 {
            let entry = format!("media/00000000-0000-4000-8000-{i:012}.png");
            z.start_file(entry, opts).unwrap();
            z.write_all(b"x").unwrap();
        }
        z.finish().unwrap();
    }
    assert!(pieces.import_from(&over_cap_zip, true, None).await.is_err());

    // 2. AgentStateStore handles > 64 projects (LRU eviction) and rebuilds corrupt recent-decks.json.
    let agent = AgentStateStore::new(&temp.0);
    for i in 0..70 {
        let pid = format!("lru-{i}");
        agent
            .update(&pid, |st| {
                st.deck = Some(json!({
                    "dealtAt": format!("2026-12-13T10:{:02}:{:02}.000Z", i / 60, i % 60),
                    "cards": [{ "tag": format!("tag-{i}") }],
                    "used": []
                }));
            })
            .await
            .unwrap();
    }
    // Corrupt recent-decks.json and verify lazy rebuild recovers the newest 16 deals!
    let recent_file = temp.0.join("agent").join("recent-decks.json");
    fs::write(&recent_file, b"{not-valid-json").unwrap();
    let rebuilt = agent.recent_decks("none", 20).await.unwrap();
    assert_eq!(rebuilt.len(), 16);
    assert_eq!(rebuilt[0].project_id, "lru-69");

    // 3. Two processes on one data folder (the app and a `kino mcp`): neither saves over the
    // other's change from its own old copy.
    let app = AgentStateStore::new(&temp.0);
    let mcp = AgentStateStore::new(&temp.0);
    app.update("shared", |st| st.next_stop = 1).await.unwrap();
    assert_eq!(mcp.read("shared").await.unwrap().next_stop, 1);
    mcp.update("shared", |st| {
        st.stops.push(json!({ "id": "C1", "status": "waiting" }));
        st.next_stop = 2;
    })
    .await
    .unwrap();
    app.update("shared", |st| st.stop_asking = Some(json!(false)))
        .await
        .unwrap();
    let both = mcp.read("shared").await.unwrap();
    assert_eq!((both.stops.len(), both.next_stop), (1, 2));
    assert_eq!(both.stop_asking, Some(json!(false)));
}

#[tokio::test]
async fn media_records_list_in_the_same_order_on_every_system() {
    let temp = TempDir::new("kino-store-media-order");
    let media = MediaLibrary::open(temp.0.join("media")).expect("open media");
    let ids: Vec<String> = (10..30).map(|n| format!("{n}.png")).collect();
    for id in ids.iter().rev() {
        let record = serde_json::from_value(serde_json::json!({ "id": id })).unwrap();
        media.write_record(id, &record).await.unwrap();
    }
    let listed = media.read_all_records().unwrap();
    assert_eq!(listed.into_iter().map(|r| r.id).collect::<Vec<_>>(), ids);
}

/// Three ways a project can be broken: each one locks only itself, and its text stays in the file.
#[tokio::test]
async fn a_project_that_does_not_read_locks_only_itself() {
    let temp = TempDir::new("kino-unread");
    let store = ProjectStore::open(&temp.0).unwrap();
    let folder = store.create_folder("Clients").await.unwrap();
    for id in ["first", "large", "number", "layer", "last"] {
        let inside = (id == "layer").then_some(folder.id.as_str());
        let doc = sample_doc(id, &format!("The {id} film"));
        store.create_project(doc, inside).await.unwrap();
    }
    let media = "0f0f0f0f-0000-4000-8000-000000000001.mp4";
    let mut file: Value =
        serde_json::from_str(&fs::read_to_string(store.store_path()).unwrap()).unwrap();
    file["projects"][1]["filler"] = json!(vec![0; kino_schema::MAX_TREE_NODES]);
    file["projects"][2]["document"]["scenes"][0]["width"] = json!("TOO LARGE");
    file["projects"][3]["document"]["scenes"][0]["layers"][0] =
        json!({ "id": "l1", "type": "nothing", "src": format!("/api/media/{media}") });
    let text = |file: &Value, n: usize| {
        let project = serde_json::to_string(&file["projects"][n]).unwrap();
        project.replace("\"TOO LARGE\"", "1e999")
    };
    let broken: Vec<String> = (1..4).map(|n| text(&file, n)).collect();
    let whole = serde_json::to_string(&file).unwrap();
    fs::write(store.store_path(), whole.replace("\"TOO LARGE\"", "1e999")).unwrap();

    let store = ProjectStore::open(&temp.0).unwrap();
    let ids = |list: Vec<kino_store::ProjectSummary>| -> BTreeSet<String> {
        list.into_iter().map(|p| p.id).collect()
    };
    let read = BTreeSet::from(["first".to_string(), "last".to_string()]);
    assert_eq!(ids(store.list_projects().await.unwrap()), read);
    let unread = store.list_unread_projects().await.unwrap();
    let named: Vec<_> = unread
        .iter()
        .map(|p| (p.id.as_deref(), p.name.as_str()))
        .collect();
    assert_eq!(
        named,
        [
            (Some("large"), "The large film"),
            (Some("number"), "The number film"),
            (Some("layer"), "The layer film"),
        ]
    );
    assert!(unread[0].reason.contains("too many values"), "{unread:?}");
    assert!(unread.iter().all(|p| !p.reason.is_empty()));

    // Saving, adding and deleting others leaves the broken ones as they were, in their places.
    store.rename_project("first", "Renamed").await.unwrap();
    store
        .create_project(sample_doc("new", "New"), None)
        .await
        .unwrap();
    let saved = fs::read_to_string(store.store_path()).unwrap();
    let places: Vec<usize> = broken
        .iter()
        .map(|text| saved.find(text).unwrap())
        .collect();
    assert!(places.is_sorted());
    assert!(saved.find("Renamed").unwrap() < places[0]);
    store.trash_project("last").await.unwrap();
    store.delete_project_forever("last").await.unwrap();
    let saved = fs::read_to_string(store.store_path()).unwrap();
    assert!(broken.iter().all(|text| saved.contains(text)));

    // Nothing takes away what a broken project needs, and a call to it says why it fails.
    let used = store.project_media_references().await.unwrap();
    assert!(
        used.iter()
            .any(|p| p.id == "layer" && p.media_ids == [media])
    );
    for refused in [
        store.get_project("large").await.map(|_| ()),
        store.trash_project("large").await.map(|_| ()),
        store
            .create_project(sample_doc("large", "Again"), None)
            .await
            .map(|_| ()),
    ] {
        let why = refused.unwrap_err().to_string();
        assert!(why.contains("\"The large film\" does not read"), "{why}");
    }
    let why = store
        .delete_folder(&folder.id)
        .await
        .unwrap_err()
        .to_string();
    assert!(why.contains("The layer film"), "{why}");
}
