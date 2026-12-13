//! `kino-store`: persisted workspace store, atomic IO, reentrant & advisory locking,
//! O(1) `store.json` caching, revision history, comments, shares, media retention,
//! `.kinopiece` archives, agent & dashboard state, bounded cache pruners, and perf-budget guards.

pub mod agent_state;
pub mod atomic;
pub mod comments;
pub mod dashboard_state;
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
    current_turn, family_of, turn_over, AgentCodes, AgentPlan, AgentState, AgentStateStore,
    AgentTurn, CurrentProjectStore, HouseMemory, HouseMemoryRecord, RecentDeckEntry, TasteLog,
    HOUSE_MAX, MAX_BOARDS, MAX_BOOKKEEPING_PROJECTS, MAX_CACHE_PROJECTS,
    MAX_EVENTS_KEPT_IN_MEMORY, MAX_EVENT_LINES, MAX_EVENT_PROJECTS, MAX_NOTES, MAX_STOPS,
    MAX_TURNS, RECENT_DECKS_KEPT, TASTE_LOG_BYTES, TASTE_LOG_FILE, TASTE_LOG_KEEP, TURN_GAP_MS,
};
pub use atomic::{
    append_private, current_uid, ensure_private_dir, file_stamp, open_dir_nofollow,
    open_file_nofollow_read, percent_decode_component, percent_encode_component,
    remove_tree_nofollow, sync_dir_best_effort, sync_dir_handle, write_atomic, write_atomic_fast,
    FileStamp, LruMap, DIR_MODE, FILE_MODE, O_DIRECTORY, O_NOFOLLOW,
};
pub use comments::{
    author_id_for_key_hash, can_write_comments, change_comment, comment_inbox_line,
    comment_key_hash, comment_list_text, comment_where, new_comment, public_comment,
    public_comments, remove_comment, same_author_key, time_in_scene, CommentActor, CommentPatch,
    NewCommentInput, COMMENT_KEY_HEADER, MAX_COMMENT_TIME,
};
pub use dashboard_state::{
    read_runtime_file, write_runtime_file, ApprovalAnswer, ApprovalDecision, ApprovalKindSpec,
    ApprovalRecord, ApprovalRequest, ApprovalResult, ApprovedRunReply, DashboardEvent,
    DashboardStateStore, HoldState, RuntimeInfo, APPROVALS_KEPT, EVENTS_KEPT, REVIEW_KEYS_KEPT,
    RUNTIME_FILE_MAX_BYTES, RUNTIME_VERSION,
};
pub use error::{StoreError, StoreResult};
pub use history::{validate_history_id, ProjectHistory};
pub use lock::{
    global_root_pool, run_root_serialized, AdvisoryFileLock, KeyedMutexPool, KeyedSerialQueue,
    ReentrantLock,
};
pub use media::{
    document_media_ids, is_sidecar_of, is_valid_media_id, media_allowed_in, parse_media_source,
    record_project_use, released_media_record, CarriedKnowledge, CarryHolds, MediaLibrary,
    MediaProjectRef, MediaRecord, ParsedMediaSource, ReleaseDecision, ReleaseMediaReport,
    MEDIA_SIDECAR_SUFFIXES,
};
pub use perf::{global_perf_counters, PerfCounters, PerfSnapshot};
pub use pieces::{
    piece_line, ExportPieceResult, ImportPieceResult, PieceFileLimits, PieceStore, SavePieceInput,
    StoredPiece,
};
pub use pruner::{
    prune_draft_renders, render_stem, trim_lru_cache_dir, CachePruner, DraftRenderPruneOptions,
    LruTrimOptions, PruneReport, RenderPruneThrottle, CHECK_PROXY_LIMIT_BYTES,
    FLOW_CACHE_LIMIT_BYTES, LOOK_CACHE_LIMIT_BYTES, POSTER_CACHE_LIMIT_BYTES,
    RENDER_DRAFT_LIMIT_BYTES, RENDER_PRUNE_MIN_INTERVAL_MS,
};
pub use shares::{
    hide_share_secrets, random_token_secret_43, same_secret, Access, AccessRole, CreatedShare,
    ShareGrant, ShareLinkPayload, ShareStore, SingleUseShareLinks, MAX_ACTIVE_SHARES_PER_PROJECT,
    SHARE_LINK_RESULT, SHARE_STORE_VERSION,
};
pub use store::{
    copy_project_document, create_operation_request, default_merge_documents, kino_ops_merge_fn,
    valid_operation_request, validate_document, validate_id, validate_name, ApplyOperationsInput,
    DeleteFolderResult, FolderSummary, MergeFn, MergeResult, OperationRequest, ProjectEntry,
    ProjectStore, ProjectSummary, ReadonlyProjectEntry, SaveEasingInput, SaveTextEffectInput,
    UpdateProjectOptions, UpdateProjectResult,
};

/// Alias for [`ProjectStore`] used by higher-level service crates.
pub type Store = ProjectStore;
