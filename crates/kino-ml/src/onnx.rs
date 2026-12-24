//! ONNX Runtime (`ort 2.0`) dynamic library discovery and session manager.
//!
//! Enforces kino's efficiency rules by default: at most 2 intra-op threads, 1 inter-op
//! thread, and thread spinning disabled (`allow_spinning = 0`) so idle ONNX sessions
//! never burn CPU. On macOS arm64, registers CoreML EP with graceful CPU fallback.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::{AutoDevicePolicy, GraphOptimizationLevel};
use sha2::{Digest, Sha256};

use crate::MlError;

/// Default intra-op thread count.
pub const DEFAULT_INTRA_THREADS: usize = 2;
/// Minimum allowed intra-op thread count via `KINO_ONNX_THREADS`.
pub const MIN_INTRA_THREADS: usize = 1;
/// Maximum allowed intra-op thread count via `KINO_ONNX_THREADS`.
pub const MAX_INTRA_THREADS: usize = 8;

/// Platform-specific dynamic library filename for ONNX Runtime.
#[cfg(target_os = "macos")]
pub const ORT_DYLIB_FILENAME: &str = "libonnxruntime.dylib";
#[cfg(target_os = "linux")]
pub const ORT_DYLIB_FILENAME: &str = "libonnxruntime.so";
#[cfg(target_os = "windows")]
pub const ORT_DYLIB_FILENAME: &str = "onnxruntime.dll";

/// The ONNX Runtime kino fetches itself: Microsoft's own release archive (MIT), pinned. Its minor
/// version is the API version the `ort` crate is built for (the `api-31` feature).
#[derive(Debug, Clone, Copy)]
pub struct OnnxRuntimeRelease {
    pub url: &'static str,
    /// The archive's file name, size and hash.
    pub archive: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
    /// The library's path in the archive, its size and hash.
    pub library: &'static str,
    pub library_bytes: u64,
    pub library_sha256: &'static str,
    /// The license's path in the archive.
    pub license: &'static str,
}

/// None where Microsoft ships no build of this version (Intel Macs: the last was 1.23).
pub const ONNX_RUNTIME: Option<OnnxRuntimeRelease> = if cfg!(all(
    target_os = "macos",
    target_arch = "aarch64"
)) {
    Some(OnnxRuntimeRelease {
        url: "https://github.com/microsoft/onnxruntime/releases/download/v1.31.1/onnxruntime-osx-arm64-1.31.1.tgz",
        archive: "onnxruntime-osx-arm64-1.31.1.tgz",
        bytes: 36_936_435,
        sha256: "2e1344a1926ee50eb25b38153cb6992c3567515aef0e677a1a520a1798896d6f",
        library: "onnxruntime-osx-arm64-1.31.1/lib/libonnxruntime.1.31.1.dylib",
        library_bytes: 44_797_256,
        library_sha256: "17500d6b1e37e70f43a2c57d94233a1bc29fbcb297be0a5f8c7c13184f3307ba",
        license: "onnxruntime-osx-arm64-1.31.1/LICENSE",
    })
} else {
    None
};

/// Where kino keeps the ONNX Runtime it fetched: `<data>/models/onnxruntime-1.31.1`.
pub fn onnx_runtime_folder(data_dir: &Path) -> PathBuf {
    data_dir.join("models/onnxruntime-1.31.1")
}

/// The data folder of the running kino, whose fetched library every manager may use.
static DATA_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Lets every `OnnxRuntimeManager` of this process find the library kept in this data folder.
pub fn use_data_dir(data_dir: &Path) {
    if let Ok(mut dir) = DATA_DIR.lock() {
        *dir = Some(data_dir.to_path_buf());
    }
}

/// The library kino fetched into the data folder, there or not.
fn fetched_library() -> Option<PathBuf> {
    let dir = DATA_DIR.lock().ok()?.clone()?;
    Some(onnx_runtime_folder(&dir).join(ORT_DYLIB_FILENAME))
}

/// Whether a file has this SHA-256.
pub fn has_sha256(path: &Path, sha256: &str) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut hash = Sha256::new();
    std::io::copy(&mut file, &mut hash).is_ok()
        && hash.finalize()[..]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
            == sha256
}

/// Whether a library's own file name (`libonnxruntime.1.22.0.dylib`, behind Homebrew's link) says
/// it is older than `ort` can use: loading it would only fail.
fn too_old(path: &Path) -> bool {
    let real = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let name = real
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    name.strip_prefix("libonnxruntime.1.")
        .and_then(|rest| rest.split('.').next()?.parse::<u32>().ok())
        .is_some_and(|minor| minor < ort::MINOR_VERSION)
}

/// Session configuration honoring kino's CPU efficiency rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnnxSessionConfig {
    /// Threads used within a single operator (default: 2, or `KINO_ONNX_THREADS` clamped to 1..=8).
    pub intra_threads: usize,
    /// Threads used across graph branches (default: 1).
    pub inter_threads: usize,
    /// Whether intra-op worker threads spin while waiting (default: false to avoid idle CPU spikes).
    pub intra_op_spinning: bool,
    /// Whether inter-op worker threads spin while waiting (default: false).
    pub inter_op_spinning: bool,
    /// Enable CoreML Execution Provider on macOS arm64 with graceful CPU fallback.
    pub use_coreml: bool,
    /// Optional cache directory for compiled CoreML graphs.
    pub coreml_cache_dir: Option<PathBuf>,
}

impl Default for OnnxSessionConfig {
    fn default() -> Self {
        Self::from_env()
    }
}

impl OnnxSessionConfig {
    /// Build the default efficiency-capped configuration, honoring `KINO_ONNX_THREADS` (1..=8).
    pub fn from_env() -> Self {
        let env_threads = std::env::var("KINO_ONNX_THREADS").ok();
        Self::from_thread_str(env_threads.as_deref())
    }

    /// Build a configuration from an optional thread count string (for deterministic tests).
    pub fn from_thread_str(raw: Option<&str>) -> Self {
        let intra_threads = raw
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .map(|v| v.round() as isize)
            .filter(|&v| v >= MIN_INTRA_THREADS as isize && v <= MAX_INTRA_THREADS as isize)
            .map(|v| v as usize)
            .unwrap_or(DEFAULT_INTRA_THREADS);

        Self {
            intra_threads,
            inter_threads: 1,
            intra_op_spinning: false,
            inter_op_spinning: false,
            use_coreml: cfg!(all(target_os = "macos", target_arch = "aarch64")),
            coreml_cache_dir: None,
        }
    }

    /// Override intra-op thread count (clamped to `1..=8`).
    pub fn with_intra_threads(mut self, threads: usize) -> Self {
        self.intra_threads = threads.clamp(MIN_INTRA_THREADS, MAX_INTRA_THREADS);
        self
    }

    /// Override CoreML execution provider usage.
    pub fn with_coreml(mut self, enabled: bool) -> Self {
        self.use_coreml = enabled;
        self
    }

    /// Set a directory for compiled CoreML model caches.
    pub fn with_coreml_cache_dir(mut self, dir: PathBuf) -> Self {
        self.coreml_cache_dir = Some(dir);
        self
    }
}

/// Candidate search paths checked when locating `libonnxruntime`.
pub fn onnx_dylib_candidates(extra_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut candidates = Vec::new();

    // 1. Explicit environment overrides.
    for key in ["ORT_DYLIB_PATH", "KINO_ORT_DYLIB_PATH"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                candidates.push(PathBuf::from(trimmed));
            }
        }
    }

    // 2. Caller-provided search roots (directories or direct dylib paths).
    for root in extra_roots {
        if root.extension().is_some() {
            candidates.push(root.clone());
        } else {
            candidates.push(root.join(ORT_DYLIB_FILENAME));
            candidates.push(
                root.join("Contents")
                    .join("Frameworks")
                    .join(ORT_DYLIB_FILENAME),
            );
            candidates.push(root.join("Frameworks").join(ORT_DYLIB_FILENAME));
            candidates.push(root.join("lib").join(ORT_DYLIB_FILENAME));
        }
    }

    // 3. Bundled macOS app Contents/Frameworks/ relative to the running executable.
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        candidates.push(exe_dir.join(ORT_DYLIB_FILENAME));
        if let Some(contents_dir) = exe_dir.parent() {
            candidates.push(contents_dir.join("Frameworks").join(ORT_DYLIB_FILENAME));
        }
    }

    // 4. The one kino fetched into its data folder.
    candidates.extend(fetched_library());

    // 5. Homebrew and standard macOS/Unix system library locations.
    #[cfg(target_os = "macos")]
    {
        candidates.push(PathBuf::from("/opt/homebrew/lib").join(ORT_DYLIB_FILENAME));
        candidates
            .push(PathBuf::from("/opt/homebrew/opt/onnxruntime/lib").join(ORT_DYLIB_FILENAME));
        candidates.push(PathBuf::from("/usr/local/lib").join(ORT_DYLIB_FILENAME));
        candidates.push(PathBuf::from("/usr/local/opt/onnxruntime/lib").join(ORT_DYLIB_FILENAME));
    }

    #[cfg(target_os = "linux")]
    {
        candidates.push(PathBuf::from("/usr/local/lib").join(ORT_DYLIB_FILENAME));
        candidates.push(PathBuf::from("/usr/lib").join(ORT_DYLIB_FILENAME));
    }

    candidates
}

/// Discover the first existing `libonnxruntime` dynamic library on disk.
pub fn discover_onnx_dylib(extra_roots: &[PathBuf]) -> Option<PathBuf> {
    onnx_dylib_candidates(extra_roots)
        .into_iter()
        .find(|path| path.is_file() && !too_old(path))
}

/// Opens the library that runs the local models, as the first model would: where it is, None when it
/// is not here yet, or why it does not open.
pub fn open_library(data_dir: &Path) -> Result<Option<PathBuf>, String> {
    let manager = OnnxRuntimeManager::new().with_search_root(data_dir.to_path_buf());
    let Ok(path) = manager.resolve_dylib_path() else {
        return Ok(None);
    };
    match manager.environment() {
        Ok(_) => Ok(Some(path)),
        Err(err) => Err(err.to_string()),
    }
}

/// Why the library at `path` did not open, from what the system said.
fn not_opened(path: &Path, said: &str) -> String {
    let path = path.display();
    if said.contains("code signature") || said.contains("Team ID") {
        return format!(
            "macOS does not let this kino open {path}: a signed app opens only libraries signed with it. The newest kino has its own copy inside; or set KINO_ORT_DYLIB_PATH to one signed with this app"
        );
    }
    let said: String = said.chars().take(300).collect();
    format!("Failed to load ONNX Runtime from {path}: {said}")
}

/// Process-wide cached ONNX Runtime environment (since dynamic library init is global in `ort`).
/// A failure is not kept: a library fetched later can still be loaded.
static GLOBAL_ORT_ENV: OnceLock<Environment> = OnceLock::new();

/// Manages dynamic ONNX Runtime initialization and builds efficiency-capped `Session`s.
#[derive(Debug, Clone)]
pub struct OnnxRuntimeManager {
    extra_search_roots: Vec<PathBuf>,
    explicit_dylib: Option<PathBuf>,
    default_config: OnnxSessionConfig,
}

impl Default for OnnxRuntimeManager {
    fn default() -> Self {
        Self::new()
    }
}

impl OnnxRuntimeManager {
    /// Create a manager using standard dylib discovery and default efficiency-capped settings.
    pub fn new() -> Self {
        Self {
            extra_search_roots: Vec::new(),
            explicit_dylib: None,
            default_config: OnnxSessionConfig::from_env(),
        }
    }

    /// Pin a specific `libonnxruntime` dylib path (bypassing automatic discovery).
    pub fn with_dylib_path(mut self, path: PathBuf) -> Self {
        self.explicit_dylib = Some(path);
        self
    }

    /// Add an additional search root for `libonnxruntime` (e.g. a repository or app bundle root).
    pub fn with_search_root(mut self, root: PathBuf) -> Self {
        self.extra_search_roots.push(root);
        self
    }

    /// Override the default session configuration.
    pub fn with_default_config(mut self, config: OnnxSessionConfig) -> Self {
        self.default_config = config;
        self
    }

    /// Return the default session configuration used when none is passed explicitly.
    pub fn default_config(&self) -> &OnnxSessionConfig {
        &self.default_config
    }

    /// Resolve the dynamic library path without loading it.
    pub fn resolve_dylib_path(&self) -> Result<PathBuf, MlError> {
        if let Some(explicit) = &self.explicit_dylib {
            if explicit.is_file() {
                return Ok(explicit.clone());
            }
            return Err(MlError::RuntimeUnavailable(format!(
                "ONNX Runtime library not found at configured path {}. Set ORT_DYLIB_PATH to an ONNX Runtime 1.31 or newer.",
                explicit.display()
            )));
        }

        discover_onnx_dylib(&self.extra_search_roots).ok_or_else(|| {
            MlError::RuntimeUnavailable(format!(
                "ONNX Runtime shared library ({ORT_DYLIB_FILENAME}) is not here yet. kino fetches it on the first make_sound; or set ORT_DYLIB_PATH to an ONNX Runtime 1.31 or newer."
            ))
        })
    }

    /// Initialize (or reuse) the ONNX Runtime environment.
    pub fn environment(&self) -> Result<Environment, MlError> {
        let dylib_path = self.resolve_dylib_path()?;
        if let Some(env) = GLOBAL_ORT_ENV.get() {
            return Ok(env.clone());
        }
        // A file kino fetched is checked again before it is loaded; a changed one is removed, so
        // the next use fetches it again.
        if fetched_library().as_deref() == Some(dylib_path.as_path())
            && !ONNX_RUNTIME.is_some_and(|own| has_sha256(&dylib_path, own.library_sha256))
        {
            let _ = std::fs::remove_file(&dylib_path);
            return Err(MlError::RuntimeUnavailable(format!(
                "ONNX Runtime at {} was not the file kino fetched, so it was removed, not loaded. The next call fetches it again.",
                dylib_path.display()
            )));
        }

        let init_result = ort::init_from(&dylib_path)
            // Only the debug text of this error holds the system's reason.
            .map_err(|err| not_opened(&dylib_path, &format!("{err:?}")))
            .and_then(|builder| {
                builder
                    .with_name("kino-ml")
                    // The library reports its use to its maker unless told not to.
                    .with_telemetry(false)
                    .build()
                    .map_err(|err| format!("Failed to initialize ONNX Runtime environment: {err}"))
            });

        let env = init_result.map_err(MlError::RuntimeUnavailable)?;
        let _ = GLOBAL_ORT_ENV.set(env.clone());
        Ok(env)
    }

    /// Load an ONNX model from disk with kino's efficiency defaults (2 intra threads, non-spinning,
    /// CoreML EP on macOS arm64 with graceful CPU fallback).
    pub fn load_session(
        &self,
        model_path: &Path,
        config: Option<&OnnxSessionConfig>,
    ) -> Result<Session, MlError> {
        if !model_path.is_file() {
            return Err(MlError::ModelUnavailable(format!(
                "ONNX model file not found: {}",
                model_path.display()
            )));
        }

        let env = self.environment()?;
        let cfg = config.unwrap_or(&self.default_config);

        let mut builder = Session::builder(&env)
            .map_err(|err| MlError::Ml(format!("Failed to create ONNX session builder: {err}")))?;

        builder = builder
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .unwrap_or_else(|e| e.recover())
            .with_intra_threads(cfg.intra_threads)
            .map_err(|err| MlError::Ml(format!("Failed to set ONNX intra_threads: {err}")))?
            .with_inter_threads(cfg.inter_threads)
            .map_err(|err| MlError::Ml(format!("Failed to set ONNX inter_threads: {err}")))?
            .with_intra_op_spinning(cfg.intra_op_spinning)
            .unwrap_or_else(|e| e.recover())
            .with_inter_op_spinning(cfg.inter_op_spinning)
            .unwrap_or_else(|e| e.recover());

        if !cfg.use_coreml {
            // Without this the library adds Core ML by itself.
            builder = builder
                .with_auto_device(AutoDevicePolicy::PreferCPU)
                .unwrap_or_else(|e| e.recover());
        }
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        if cfg.use_coreml {
            let mut coreml = ort::ep::CoreML::default();
            if let Some(cache_dir) = &cfg.coreml_cache_dir {
                coreml = coreml.with_model_cache_dir(cache_dir.to_string_lossy().as_ref());
            }
            // Graceful fallback to CPU if CoreML EP is not compiled into the loaded dylib
            // or rejects registration.
            builder = builder
                .with_execution_providers([coreml.build()])
                .unwrap_or_else(|e| e.recover());
        }

        builder.commit_from_file(model_path).map_err(|err| {
            MlError::Ml(format!(
                "Failed to load ONNX model {}: {err}",
                model_path.display()
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_config_defaults_enforce_efficiency_caps() {
        let cfg = OnnxSessionConfig::from_thread_str(None);
        assert_eq!(cfg.intra_threads, 2);
        assert_eq!(cfg.inter_threads, 1);
        assert!(!cfg.intra_op_spinning);
        assert!(!cfg.inter_op_spinning);
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        assert!(cfg.use_coreml);
    }

    #[test]
    fn session_config_parses_and_clamps_thread_env() {
        assert_eq!(
            OnnxSessionConfig::from_thread_str(Some("4")).intra_threads,
            4
        );
        assert_eq!(
            OnnxSessionConfig::from_thread_str(Some("1")).intra_threads,
            1
        );
        assert_eq!(
            OnnxSessionConfig::from_thread_str(Some("0")).intra_threads,
            2
        );
        assert_eq!(
            OnnxSessionConfig::from_thread_str(Some("99")).intra_threads,
            2
        );
        assert_eq!(
            OnnxSessionConfig::from_thread_str(Some("abc")).intra_threads,
            2
        );
        assert_eq!(
            OnnxSessionConfig::from_thread_str(None)
                .with_intra_threads(64)
                .intra_threads,
            8
        );
    }

    #[test]
    fn a_library_macos_refuses_says_so_in_plain_words() {
        let path = Path::new("/data/models/libonnxruntime.dylib");
        let refused = "dlopen(/data/models/libonnxruntime.dylib, 0x0006): tried: '...' (code signature in <0A> '...' not valid for use in process: mapping process and mapped file (non-platform) have different Team IDs)";
        let said = not_opened(path, refused);
        assert!(
            said.contains("signed app opens only") && !said.contains("0x0006"),
            "{said}"
        );
        assert!(not_opened(path, "wrong architecture").contains("wrong architecture"));
    }

    #[test]
    fn missing_explicit_dylib_returns_honest_runtime_unavailable() {
        let mgr = OnnxRuntimeManager::new().with_dylib_path(PathBuf::from(
            "/nonexistent/kino-ml-missing-libonnxruntime.dylib",
        ));
        let err = mgr.resolve_dylib_path().unwrap_err();
        match err {
            MlError::RuntimeUnavailable(msg) => {
                assert!(msg.contains("not found"));
                assert!(msg.contains("ORT_DYLIB_PATH"));
            }
            other => panic!("expected RuntimeUnavailable, got {other:?}"),
        }
    }

    #[test]
    fn a_changed_fetched_library_is_removed_and_an_old_one_is_not_picked() {
        let dir = std::env::temp_dir().join(format!("kino-ort-{}", std::process::id()));
        let own = onnx_runtime_folder(&dir).join(ORT_DYLIB_FILENAME);
        std::fs::create_dir_all(own.parent().expect("folder")).expect("temp dir");
        std::fs::write(&own, b"not the library").expect("write");
        use_data_dir(&dir);
        assert!(onnx_dylib_candidates(&[]).contains(&own));
        let manager = OnnxRuntimeManager::new().with_dylib_path(own.clone());
        let said = manager.environment().unwrap_err().to_string();
        assert!(said.contains("not loaded"), "{said}");
        assert!(!own.exists());
        // Homebrew's link to an older version: `ort` needs 1.31.
        let old = dir.join("libonnxruntime.1.22.0.dylib");
        let link = dir.join(ORT_DYLIB_FILENAME);
        std::fs::write(&old, b"").expect("write");
        std::os::unix::fs::symlink(&old, &link).expect("link");
        assert!(too_old(&link) && !too_old(&dir.join("libonnxruntime.1.31.1.dylib")));
        assert_ne!(discover_onnx_dylib(std::slice::from_ref(&dir)), Some(link));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_model_returns_honest_model_unavailable() {
        let mgr = OnnxRuntimeManager::new();
        let err = mgr
            .load_session(Path::new("/nonexistent/missing-model.onnx"), None)
            .unwrap_err();
        match err {
            MlError::ModelUnavailable(msg) => {
                assert!(msg.contains("missing-model.onnx"));
            }
            other => panic!("expected ModelUnavailable, got {other:?}"),
        }
    }
}
