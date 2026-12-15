//! ONNX Runtime (`ort 2.0`) dynamic library discovery and session manager.
//!
//! Enforces kino's efficiency rules by default: at most 2 intra-op threads, 1 inter-op
//! thread, and thread spinning disabled (`allow_spinning = 0`) so idle ONNX sessions
//! never burn CPU. On macOS arm64, registers CoreML EP with graceful CPU fallback.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;

use crate::MlError;

/// Default intra-op thread count (matches `backend/music-embed.mjs onnxSessionOptions`).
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

    // 4. Homebrew and standard macOS/Unix system library locations.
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

    // 5. Existing node_modules ONNX Runtime shared libraries (when running inside a kino checkout).
    let mut node_roots: Vec<PathBuf> = extra_roots.iter().filter(|p| p.is_dir()).cloned().collect();
    if let Ok(cwd) = std::env::current_dir() {
        node_roots.push(cwd);
    }
    for root in node_roots {
        collect_node_modules_ort_candidates(&root, &mut candidates);
    }

    candidates
}

fn collect_node_modules_ort_candidates(root: &Path, out: &mut Vec<PathBuf>) {
    let platform_dir = if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "win32"
    };
    let arch_dir = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };

    let bin_root = root
        .join("node_modules")
        .join("onnxruntime-node")
        .join("bin");
    if let Ok(entries) = std::fs::read_dir(&bin_root) {
        let mut napi_dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        napi_dirs.sort();
        napi_dirs.reverse();
        for napi in napi_dirs {
            let target_dir = napi.join(platform_dir).join(arch_dir);
            if let Ok(files) = std::fs::read_dir(&target_dir) {
                let mut matched: Vec<PathBuf> = files
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        p.file_name()
                            .and_then(|n| n.to_str())
                            .map(|name| {
                                name == ORT_DYLIB_FILENAME
                                    || (name.starts_with("libonnxruntime.")
                                        && name.ends_with(".dylib"))
                                    || (name.starts_with("libonnxruntime.so"))
                            })
                            .unwrap_or(false)
                    })
                    .collect();
                matched.sort();
                out.extend(matched);
            }
        }
    }

    // Also check sherpa-onnx native package directory if present.
    let sherpa_dir = root
        .join("node_modules")
        .join(format!("sherpa-onnx-{platform_dir}-{arch_dir}"));
    if sherpa_dir.is_dir()
        && let Ok(files) = std::fs::read_dir(&sherpa_dir)
    {
        let mut matched: Vec<PathBuf> = files
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|name| {
                        name == ORT_DYLIB_FILENAME
                            || (name.starts_with("libonnxruntime.") && name.ends_with(".dylib"))
                    })
                    .unwrap_or(false)
            })
            .collect();
        matched.sort();
        out.extend(matched);
    }
}

/// Discover the first existing `libonnxruntime` dynamic library on disk.
pub fn discover_onnx_dylib(extra_roots: &[PathBuf]) -> Option<PathBuf> {
    onnx_dylib_candidates(extra_roots)
        .into_iter()
        .find(|path| path.is_file())
}

/// Process-wide cached ONNX Runtime environment (since dynamic library init is global in `ort`).
static GLOBAL_ORT_ENV: OnceLock<Result<(PathBuf, Environment), String>> = OnceLock::new();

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
                "ONNX Runtime library not found at configured path {}. Set ORT_DYLIB_PATH or install onnxruntime (macOS: brew install onnxruntime).",
                explicit.display()
            )));
        }

        discover_onnx_dylib(&self.extra_search_roots).ok_or_else(|| {
            MlError::RuntimeUnavailable(format!(
                "ONNX Runtime shared library ({ORT_DYLIB_FILENAME}) was not found. Set ORT_DYLIB_PATH, bundle it in Contents/Frameworks/, or install onnxruntime (macOS: brew install onnxruntime)."
            ))
        })
    }

    /// Initialize (or reuse) the ONNX Runtime environment.
    pub fn environment(&self) -> Result<Environment, MlError> {
        let dylib_path = self.resolve_dylib_path()?;
        if let Some(cached) = GLOBAL_ORT_ENV.get() {
            return match cached {
                Ok((_, env)) => Ok(env.clone()),
                Err(msg) => Err(MlError::RuntimeUnavailable(msg.clone())),
            };
        }

        let init_result = ort::init_from(&dylib_path)
            .map_err(|err| {
                format!(
                    "Failed to load ONNX Runtime from {}: {err}",
                    dylib_path.display()
                )
            })
            .and_then(|builder| {
                builder
                    .with_name("kino-ml")
                    .build()
                    .map_err(|err| format!("Failed to initialize ONNX Runtime environment: {err}"))
            });

        match init_result {
            Ok(env) => {
                let _ = GLOBAL_ORT_ENV.set(Ok((dylib_path, env.clone())));
                Ok(env)
            }
            Err(msg) => {
                // Only cache the failure if we didn't specify a custom explicit path in a test.
                if self.explicit_dylib.is_none() {
                    let _ = GLOBAL_ORT_ENV.set(Err(msg.clone()));
                }
                Err(MlError::RuntimeUnavailable(msg))
            }
        }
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
