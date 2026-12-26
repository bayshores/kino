//! `kino-store`: persisted workspace store, atomic IO, reentrant & advisory locking,
//! O(1) `store.json` caching, revision history, comments, shares, media retention,
//! `.kinopiece` archives, agent & dashboard state, bounded cache pruners, and perf-budget guards.

pub mod agent_state;
mod approval_match;
pub mod atomic;
pub mod comments;
pub mod dashboard_state;
pub mod dna_cache;
pub mod error;
pub mod history;
pub mod lock;
pub mod media;
pub mod perf;
pub mod pieces;
pub mod pruner;
pub mod shares;
pub mod store;

pub use tokio;

pub use agent_state::{
    AgentCodes, AgentPlan, AgentState, AgentStateStore, AgentTurn, CurrentProjectStore, HOUSE_MAX,
    HouseMemory, HouseMemoryRecord, MAX_BOARDS, MAX_BOOKKEEPING_PROJECTS, MAX_CACHE_PROJECTS,
    MAX_EVENT_LINES, MAX_EVENT_PROJECTS, MAX_EVENTS_KEPT_IN_MEMORY, MAX_NOTES, MAX_STOPS,
    MAX_TURNS, RECENT_DECKS_KEPT, RecentDeckEntry, TASTE_LOG_BYTES, TASTE_LOG_FILE, TASTE_LOG_KEEP,
    TURN_GAP_MS, TasteLog, current_turn, family_of, turn_over,
};
pub use atomic::{
    DIR_MODE, FILE_MODE, FileStamp, LruMap, O_DIRECTORY, O_NOFOLLOW, append_private, current_uid,
    ensure_private_dir, file_stamp, open_dir_nofollow, open_file_nofollow_read,
    percent_decode_component, percent_encode_component, remove_tree_nofollow, sync_dir_best_effort,
    sync_dir_handle, write_atomic, write_atomic_fast,
};
pub use comments::{
    COMMENT_KEY_HEADER, CommentActor, CommentPatch, MAX_COMMENT_TIME, NewCommentInput,
    author_id_for_key_hash, can_write_comments, change_comment, comment_inbox_line,
    comment_key_hash, comment_list_text, comment_where, new_comment, public_comment,
    public_comments, remove_comment, same_author_key, time_in_scene,
};
pub use dashboard_state::{
    APPROVALS_KEPT, ApprovalAnswer, ApprovalDecision, ApprovalKindSpec, ApprovalRecord,
    ApprovalRequest, ApprovalResult, ApprovedRunReply, DashboardEvent, DashboardStateStore,
    EVENTS_KEPT, FILM_APP, FILM_RISKY, FILM_SITE, FINAL_RENDER, GO_ON, HoldState, LARGE_IMPORT,
    NOT_SEEN, RUNTIME_FILE_MAX_BYTES, RUNTIME_VERSION, RuntimeInfo, VIA_AUTO, read_runtime_file,
    write_runtime_file,
};
pub use dna_cache::{load_ref_dna, ref_dna_path, save_ref_dna};
pub use error::{StoreError, StoreResult};
pub use history::{ProjectHistory, validate_history_id};
pub use kino_schema::approval_rules::EXPORT_ANYWAY;
pub use lock::{
    AdvisoryFileLock, KeyedMutexPool, KeyedSerialQueue, ReentrantLock, global_root_pool,
    run_root_serialized,
};
pub use media::{
    CarriedKnowledge, CarryHolds, MEDIA_SIDECAR_SUFFIXES, MediaLibrary, MediaProjectRef,
    MediaRecord, ParsedMediaSource, ReleaseDecision, ReleaseMediaReport, document_media_ids,
    is_sidecar_of, is_valid_media_id, media_allowed_in, parse_media_source, record_project_use,
    released_media_record,
};
pub use perf::{OwnCounters, PerfCounters, PerfSnapshot, global_perf_counters};
pub use pieces::{
    ExportPieceResult, ImportPieceResult, PieceFileLimits, PieceMediaCheck, PieceStore,
    SavePieceInput, StoredPiece, piece_line,
};
pub use pruner::{
    CHECK_PROXY_LIMIT_BYTES, CachePruner, DEPTH_CACHE_LIMIT_BYTES, DraftRenderPruneOptions,
    FLOW_CACHE_LIMIT_BYTES, INSPIRE_DNA_LIMIT_BYTES, INSPIRE_DNA_MAX_FILES, LOOK_CACHE_LIMIT_BYTES,
    LruTrimOptions, POSTER_CACHE_LIMIT_BYTES, PruneReport, RENDER_DRAFT_LIMIT_BYTES,
    RENDER_PRUNE_MIN_INTERVAL_MS, RenderPruneThrottle, SHOT_PICTURE_CACHE_LIMIT_BYTES,
    STEMS_CACHE_LIMIT_BYTES, prune_draft_renders, render_stem, trim_lru_cache_dir,
};
pub use shares::{
    Access, AccessRole, CreatedShare, MAX_ACTIVE_SHARES_PER_PROJECT, SHARE_LINK_RESULT,
    SHARE_STORE_VERSION, ShareGrant, ShareLinkPayload, ShareStore, SingleUseShareLinks,
    hide_share_secrets, random_token_secret_43, same_secret,
};
pub use store::{
    DeleteFolderResult, FolderSummary, MergeFn, MergeResult, OperationRequest, ProjectEntry,
    ProjectStore, ProjectSummary, ReadonlyProjectEntry, SaveEasingInput, SaveTextEffectInput,
    UnreadProject, UpdateProjectOptions, UpdateProjectResult, copy_project_document,
    create_operation_request, default_merge_documents, kino_ops_merge_fn, valid_operation_request,
    validate_document, validate_id, validate_name,
};

/// Alias for [`ProjectStore`] used by higher-level service crates.
pub type Store = ProjectStore;
