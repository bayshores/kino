//! Bounded on-disk cache for extracted [`RefDna`] records under `<data_root>/inspire/dna/`.
//!
//! Entries are keyed by `(ref_id, source_size, source_mtime, REF_DNA_VERSION)` and pruned
//! oldest-first to 64 files / 16 MiB via [`CachePruner::prune_inspire_dna`].
//! These helpers only run when explicitly called and never touch `store.json` or `AgentState`.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use kino_schema::{REF_DNA_VERSION, RefDna};

use crate::atomic::{
    FILE_MODE, open_file_nofollow_read, percent_encode_component, write_atomic_fast,
};
use crate::error::{StoreError, StoreResult};
use crate::pruner::{CachePruner, INSPIRE_DNA_LIMIT_BYTES};

const MAX_REF_ID_LEN: usize = 180;

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Resolve `<data_root>/inspire/dna/<encoded-ref-id>.json` with strict path-traversal checks.
pub fn ref_dna_path(data_root: &Path, ref_id: &str) -> StoreResult<PathBuf> {
    let trimmed = ref_id.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_REF_ID_LEN
        || trimmed != ref_id
        || ref_id.chars().any(|c| c.is_control())
    {
        return Err(StoreError::invalid_id("reference id"));
    }
    let encoded = percent_encode_component(ref_id);
    if encoded.is_empty() || encoded == "." || encoded == ".." {
        return Err(StoreError::invalid_id("reference id"));
    }
    Ok(CachePruner::new(data_root)
        .inspire_dna_dir()
        .join(format!("{encoded}.json")))
}

/// Load a cached [`RefDna`] only if its `(ref_id, source_size, source_mtime, REF_DNA_VERSION)`
/// stamp matches exactly. Returns `Ok(None)` on cache miss, stale stamp, or unreadable/corrupt
/// JSON so callers cleanly fall back to re-extraction.
pub fn load_ref_dna(
    data_root: &Path,
    ref_id: &str,
    source_size: u64,
    source_mtime: i64,
) -> StoreResult<Option<RefDna>> {
    let path = ref_dna_path(data_root, ref_id)?;
    let mut file = match open_file_nofollow_read(&path, "reference dna cache") {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    let meta = file.metadata()?;
    if meta.len() > INSPIRE_DNA_LIMIT_BYTES {
        return Ok(None);
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.read_to_end(&mut bytes)?;
    let Ok(dna) = serde_json::from_slice::<RefDna>(&bytes) else {
        return Ok(None);
    };
    if dna.version == REF_DNA_VERSION
        && dna.ref_id == ref_id
        && dna.source_size == source_size
        && dna.source_mtime == source_mtime
    {
        Ok(Some(dna))
    } else {
        Ok(None)
    }
}

/// Persist a [`RefDna`] atomically under `<data_root>/inspire/dna/` and prune oldest entries
/// beyond the 64-file / 16 MiB cap.
pub fn save_ref_dna(data_root: &Path, dna: &RefDna) -> StoreResult<PathBuf> {
    let path = ref_dna_path(data_root, &dna.ref_id)?;
    let bytes = serde_json::to_vec(dna)?;
    write_atomic_fast(&path, &bytes, FILE_MODE)?;
    let _ = CachePruner::new(data_root).prune_inspire_dna(None, None, now_epoch_ms())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Duration;

    use kino_schema::{ActDna, ActRole, GradePolarity, REF_DNA_VERSION, RefDna};
    use uuid::Uuid;

    use super::*;
    use crate::pruner::INSPIRE_DNA_MAX_FILES;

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

    fn make_dna(ref_id: &str, size: u64, mtime: i64) -> RefDna {
        let mut dna = RefDna {
            version: REF_DNA_VERSION,
            ref_id: ref_id.to_string(),
            source_size: size,
            source_mtime: mtime,
            duration_s: 32.0,
            fps: 24.0,
            arc: vec![ActDna {
                role: ActRole::Drop,
                cuts_per_10s: 9.0,
                shot_len_p50: 1.1,
                ..ActDna::default()
            }],
            ..RefDna::default()
        };
        dna.grade.polarity = GradePolarity::Chromatic;
        dna.refresh_style_vec();
        dna
    }

    #[test]
    fn save_and_load_ref_dna_honors_key_and_version() {
        let temp = TempDir::new("kino-dna-cache");
        let dna = make_dna("yt:abc_123", 4_200_000, 1_735_000_123);

        // Cache miss before save.
        assert!(
            load_ref_dna(&temp.0, "yt:abc_123", 4_200_000, 1_735_000_123)
                .unwrap()
                .is_none()
        );

        let saved_path = save_ref_dna(&temp.0, &dna).expect("save ref dna");
        assert!(saved_path.exists());
        assert_eq!(
            saved_path.parent().unwrap(),
            CachePruner::new(&temp.0).inspire_dna_dir()
        );

        // Exact key match hits.
        let loaded = load_ref_dna(&temp.0, "yt:abc_123", 4_200_000, 1_735_000_123)
            .expect("load ref dna")
            .expect("cache hit");
        assert_eq!(loaded, dna);

        // Stale source_size or source_mtime misses cleanly.
        assert!(
            load_ref_dna(&temp.0, "yt:abc_123", 4_200_001, 1_735_000_123)
                .unwrap()
                .is_none()
        );
        assert!(
            load_ref_dna(&temp.0, "yt:abc_123", 4_200_000, 1_735_000_124)
                .unwrap()
                .is_none()
        );

        // Outdated schema version misses cleanly.
        let mut stale_ver = dna.clone();
        stale_ver.version = REF_DNA_VERSION + 99;
        save_ref_dna(&temp.0, &stale_ver).expect("save stale version");
        assert!(
            load_ref_dna(&temp.0, "yt:abc_123", 4_200_000, 1_735_000_123)
                .unwrap()
                .is_none()
        );

        // Corrupt JSON degrades to cache miss instead of failing.
        fs::write(&saved_path, b"{not valid json").expect("write corrupt");
        assert!(
            load_ref_dna(&temp.0, "yt:abc_123", 4_200_000, 1_735_000_123)
                .unwrap()
                .is_none()
        );

        // Empty or control-character ref_id is rejected.
        assert!(ref_dna_path(&temp.0, "").is_err());
        assert!(ref_dna_path(&temp.0, "bad\nid").is_err());
    }

    #[test]
    fn inspire_dna_pruner_evicts_oldest_by_file_and_byte_caps() {
        let temp = TempDir::new("kino-dna-prune");
        let pruner = CachePruner::new(&temp.0);
        let dir = pruner.inspire_dna_dir();
        fs::create_dir_all(&dir).expect("create dna dir");

        let now = SystemTime::now();
        for i in 0..5_u64 {
            let path = dir.join(format!("ref-{i}.json"));
            fs::write(&path, vec![b'x'; 400]).expect("write entry");
            let mtime = now
                .checked_sub(Duration::from_secs((10 - i) * 60))
                .unwrap_or(UNIX_EPOCH);
            let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
            file.set_modified(mtime).unwrap();
        }

        // Enforce file-count cap first (keep 3 newest: ref-2, ref-3, ref-4).
        let by_files = pruner
            .prune_inspire_dna(Some(1024 * 1024), Some(3), now_epoch_ms())
            .expect("prune by files");
        assert_eq!(by_files.count, 2);
        assert!(!dir.join("ref-0.json").exists());
        assert!(!dir.join("ref-1.json").exists());
        assert!(dir.join("ref-2.json").exists());
        assert!(dir.join("ref-3.json").exists());
        assert!(dir.join("ref-4.json").exists());

        // Enforce byte cap (850 bytes -> keeps 2 newest: ref-3, ref-4).
        let by_bytes = pruner
            .prune_inspire_dna(Some(850), Some(64), now_epoch_ms())
            .expect("prune by bytes");
        assert_eq!(by_bytes.count, 1);
        assert!(!dir.join("ref-2.json").exists());
        assert!(dir.join("ref-3.json").exists());
        assert!(dir.join("ref-4.json").exists());
    }

    #[test]
    fn save_ref_dna_caps_directory_at_64_files() {
        let temp = TempDir::new("kino-dna-cap64");
        let pruner = CachePruner::new(&temp.0);
        let dir = pruner.inspire_dna_dir();
        fs::create_dir_all(&dir).expect("create dna dir");

        let now = SystemTime::now();
        // Pre-populate 64 aged files so timestamps are strictly ordered.
        for i in 0..INSPIRE_DNA_MAX_FILES {
            let id = format!("yt:old-{i:03}");
            let path = ref_dna_path(&temp.0, &id).unwrap();
            let dna = make_dna(&id, 1000 + i as u64, 1_700_000_000);
            fs::write(&path, serde_json::to_vec(&dna).unwrap()).unwrap();
            let age_secs = (INSPIRE_DNA_MAX_FILES - i + 5) as u64;
            let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
            file.set_modified(now - Duration::from_secs(age_secs))
                .unwrap();
        }

        // Saving a 65th file automatically evicts the oldest entry (`yt:old-000`).
        let newest = make_dna("yt:newest", 9999, 1_700_000_100);
        save_ref_dna(&temp.0, &newest).expect("save 65th");

        let json_count = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".json"))
            .count();
        assert_eq!(json_count, INSPIRE_DNA_MAX_FILES);
        assert!(!ref_dna_path(&temp.0, "yt:old-000").unwrap().exists());
        assert!(ref_dna_path(&temp.0, "yt:newest").unwrap().exists());
    }
}
