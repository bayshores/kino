//! Instrumented operation counters checked against `tests/fixtures/perf-budget.json`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};

/// Immutable point-in-time snapshot of performance counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PerfSnapshot {
    pub store_parses: u64,
    pub store_writes: u64,
    #[serde(default)]
    pub store_bytes_written: u64,
    pub store_document_texts: u64,
    pub state_writes: u64,
    #[serde(default)]
    pub share_parses: u64,
    pub font_registries_built: u64,
}

impl PerfSnapshot {
    /// Compute the per-counter difference from an earlier snapshot (`self - before`).
    pub fn delta(&self, before: &Self) -> Self {
        Self {
            store_parses: self.store_parses.saturating_sub(before.store_parses),
            store_writes: self.store_writes.saturating_sub(before.store_writes),
            store_bytes_written: self
                .store_bytes_written
                .saturating_sub(before.store_bytes_written),
            store_document_texts: self
                .store_document_texts
                .saturating_sub(before.store_document_texts),
            state_writes: self.state_writes.saturating_sub(before.state_writes),
            share_parses: self.share_parses.saturating_sub(before.share_parses),
            font_registries_built: self
                .font_registries_built
                .saturating_sub(before.font_registries_built),
        }
    }
}

/// Lock-free atomic operation counters for verifying O(1) per-call efficiency budgets.
#[derive(Debug, Default)]
pub struct PerfCounters {
    pub store_parses: AtomicU64,
    pub store_writes: AtomicU64,
    pub store_bytes_written: AtomicU64,
    pub store_document_texts: AtomicU64,
    pub state_writes: AtomicU64,
    pub share_parses: AtomicU64,
    pub font_registries_built: AtomicU64,
}

impl PerfCounters {
    pub const fn new() -> Self {
        Self {
            store_parses: AtomicU64::new(0),
            store_writes: AtomicU64::new(0),
            store_bytes_written: AtomicU64::new(0),
            store_document_texts: AtomicU64::new(0),
            state_writes: AtomicU64::new(0),
            share_parses: AtomicU64::new(0),
            font_registries_built: AtomicU64::new(0),
        }
    }

    pub fn inc_store_parses(&self) {
        self.store_parses.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_store_writes(&self, bytes: u64) {
        self.store_writes.fetch_add(1, Ordering::Relaxed);
        self.store_bytes_written.fetch_add(bytes, Ordering::Relaxed);
    }

    pub fn inc_store_document_texts(&self) {
        self.store_document_texts.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_state_writes(&self) {
        self.state_writes.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_share_parses(&self) {
        self.share_parses.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_font_registries_built(&self) {
        self.font_registries_built.fetch_add(1, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> PerfSnapshot {
        PerfSnapshot {
            store_parses: self.store_parses.load(Ordering::Relaxed),
            store_writes: self.store_writes.load(Ordering::Relaxed),
            store_bytes_written: self.store_bytes_written.load(Ordering::Relaxed),
            store_document_texts: self.store_document_texts.load(Ordering::Relaxed),
            state_writes: self.state_writes.load(Ordering::Relaxed),
            share_parses: self.share_parses.load(Ordering::Relaxed),
            font_registries_built: self.font_registries_built.load(Ordering::Relaxed),
        }
    }

    pub fn reset(&self) {
        self.store_parses.store(0, Ordering::Relaxed);
        self.store_writes.store(0, Ordering::Relaxed);
        self.store_bytes_written.store(0, Ordering::Relaxed);
        self.store_document_texts.store(0, Ordering::Relaxed);
        self.state_writes.store(0, Ordering::Relaxed);
        self.share_parses.store(0, Ordering::Relaxed);
        self.font_registries_built.store(0, Ordering::Relaxed);
    }
}

/// The counts of one store, added to the process-wide ones too. A test reads these, so another
/// test that runs at the same moment cannot change its numbers.
#[derive(Debug, Clone, Default)]
pub struct OwnCounters(Arc<PerfCounters>);

impl OwnCounters {
    pub fn count(&self, add: impl Fn(&PerfCounters)) {
        add(global_perf_counters());
        add(&self.0);
    }

    pub fn snapshot(&self) -> PerfSnapshot {
        self.0.snapshot()
    }
}

/// Process-wide counters matching `storeCounters`, `stateCounters`, `shareCounters`, and `fontCounters`.
pub fn global_perf_counters() -> &'static PerfCounters {
    static GLOBAL: OnceLock<PerfCounters> = OnceLock::new();
    GLOBAL.get_or_init(PerfCounters::new)
}
