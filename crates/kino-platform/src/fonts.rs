//! Bundled `.ttf`/`.otf` dashboard font loader registering `Plus Jakarta Sans`, `DM Mono`,
//! `JetBrains Mono`, and `Inter` into `gpui::TextSystem`.

#[cfg(target_os = "macos")]
use std::borrow::Cow;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
use gpui::{App, SharedString};

use crate::PlatformError;

/// Canonical family names used across the Kino dashboard UI.
pub const FONT_FAMILY_DISPLAY: &str = "Plus Jakarta Sans";
pub const FONT_FAMILY_DM_MONO: &str = "DM Mono";
pub const FONT_FAMILY_JETBRAINS_MONO: &str = "JetBrains Mono";
pub const FONT_FAMILY_INTER: &str = "Inter";

#[cfg(target_os = "macos")]
/// Resolved GPUI font family names for the dashboard after registration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DashboardFonts {
    pub display: SharedString,
    pub mono: SharedString,
    pub code_mono: SharedString,
    pub ui_sans: SharedString,
}

#[cfg(target_os = "macos")]
impl Default for DashboardFonts {
    fn default() -> Self {
        Self {
            display: SharedString::from(FONT_FAMILY_DISPLAY),
            mono: SharedString::from(FONT_FAMILY_DM_MONO),
            code_mono: SharedString::from(FONT_FAMILY_JETBRAINS_MONO),
            ui_sans: SharedString::from(FONT_FAMILY_INTER),
        }
    }
}

#[cfg(target_os = "macos")]
/// Summary returned after registering dashboard fonts into `gpui::TextSystem`.
#[derive(Clone, Debug)]
pub struct LoadedFontsReport {
    pub fonts: DashboardFonts,
    pub files_loaded: Vec<PathBuf>,
    pub registered_families: Vec<String>,
    pub skipped_non_ttf: Vec<PathBuf>,
}

/// Returns `true` when `bytes` begins with a valid TrueType (`\0\x01\0\0`, `true`), OpenType
/// (`OTTO`), or TrueType Collection (`ttcf`) SFNT header accepted by CoreText / GPUI `add_fonts`.
///
/// Rejects `.woff2` (`wOF2`) or corrupt files so they are never passed to the platform text system.
pub fn is_valid_sfnt_font(bytes: &[u8]) -> bool {
    if bytes.len() < 4 {
        return false;
    }
    matches!(
        &bytes[..4],
        b"\x00\x01\x00\x00" | b"OTTO" | b"true" | b"ttcf"
    )
}

/// Default search directories for bundled `.ttf`/`.otf` dashboard fonts.
///
/// Checks the macOS `.app` bundle's `Contents/Resources/fonts` directory (derived from
/// `current_exe`), plus optional workspace root locations (`assets/fonts`, `crates/kino-ui/fonts`).
pub fn default_font_search_dirs(workspace_root: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(macos_dir) = exe.parent()
        && let Some(contents_dir) = macos_dir.parent()
    {
        let bundle_fonts = contents_dir.join("Resources").join("fonts");
        if bundle_fonts.is_dir() {
            dirs.push(bundle_fonts);
        }
    }
    if let Some(root) = workspace_root {
        for rel in ["assets/fonts", "crates/kino-ui/fonts"] {
            let candidate = root.join(rel);
            if candidate.is_dir() {
                dirs.push(candidate);
            }
        }
    }
    dirs
}

/// Returns `true` when a filename belongs to one of Kino's four dashboard font families.
fn is_dashboard_font_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    if !matches!(ext.to_ascii_lowercase().as_str(), "ttf" | "otf" | "ttc") {
        return false;
    }
    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    let lower = stem.to_ascii_lowercase();
    lower.contains("plusjakarta")
        || lower.contains("plus jakarta")
        || lower.contains("dmmono")
        || lower.contains("dm-mono")
        || lower.contains("dm_mono")
        || lower.contains("jetbrains")
        || lower.contains("inter")
}

/// Collects valid `.ttf`/`.otf` dashboard font files from `font_dirs`, deduplicating by filename.
pub fn collect_bundled_font_files(
    font_dirs: &[PathBuf],
) -> (Vec<(PathBuf, Vec<u8>)>, Vec<PathBuf>) {
    let mut loaded = Vec::new();
    let mut skipped = Vec::new();
    let mut seen_names = HashSet::new();

    for dir in font_dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|p| p.is_file())
            .collect();
        paths.sort();

        for path in paths {
            if !is_dashboard_font_file(&path) {
                continue;
            }
            let Some(file_name) = path.file_name().map(|n| n.to_os_string()) else {
                continue;
            };
            if !seen_names.insert(file_name) {
                continue;
            }
            match std::fs::read(&path) {
                Ok(bytes) if is_valid_sfnt_font(&bytes) => loaded.push((path, bytes)),
                _ => skipped.push(path),
            }
        }
    }

    (loaded, skipped)
}

#[cfg(target_os = "macos")]
fn resolve_family(all_names: &[String], needle: &str, fallback: &'static str) -> SharedString {
    all_names
        .iter()
        .find(|name| name.eq_ignore_ascii_case(fallback))
        .or_else(|| {
            all_names.iter().find(|name| {
                name.to_ascii_lowercase()
                    .contains(&needle.to_ascii_lowercase())
            })
        })
        .cloned()
        .map(SharedString::from)
        .unwrap_or_else(|| SharedString::from(fallback))
}

#[cfg(target_os = "macos")]
/// Registers raw TrueType/OpenType font bytes into `gpui::TextSystem` and resolves the four
/// dashboard font family names.
pub fn register_font_bytes(
    cx: &App,
    faces: Vec<Cow<'static, [u8]>>,
) -> Result<LoadedFontsReport, PlatformError> {
    let valid_faces: Vec<Cow<'static, [u8]>> = faces
        .into_iter()
        .filter(|bytes| is_valid_sfnt_font(bytes))
        .collect();

    let before: HashSet<String> = cx.text_system().all_font_names().into_iter().collect();
    if !valid_faces.is_empty() {
        cx.text_system()
            .add_fonts(valid_faces)
            .map_err(|err| PlatformError::Platform(format!("failed to register fonts: {err}")))?;
    }

    let after = cx.text_system().all_font_names();
    let mut registered_families: Vec<String> = after
        .iter()
        .filter(|name| !before.contains(*name))
        .cloned()
        .collect();
    registered_families.sort();

    let fonts = DashboardFonts {
        display: resolve_family(&after, "Plus Jakarta", FONT_FAMILY_DISPLAY),
        mono: resolve_family(&after, "DM Mono", FONT_FAMILY_DM_MONO),
        code_mono: resolve_family(&after, "JetBrains Mono", FONT_FAMILY_JETBRAINS_MONO),
        ui_sans: resolve_family(&after, "Inter", FONT_FAMILY_INTER),
    };

    Ok(LoadedFontsReport {
        fonts,
        files_loaded: Vec::new(),
        registered_families,
        skipped_non_ttf: Vec::new(),
    })
}

#[cfg(target_os = "macos")]
/// Loads all bundled `.ttf`/`.otf` dashboard fonts found in `font_dirs` and registers them into
/// `gpui::TextSystem`.
pub fn register_bundled_fonts(
    cx: &App,
    font_dirs: &[PathBuf],
) -> Result<LoadedFontsReport, PlatformError> {
    let (loaded, skipped) = collect_bundled_font_files(font_dirs);
    let mut files_loaded = Vec::with_capacity(loaded.len());
    let mut faces = Vec::with_capacity(loaded.len());
    for (path, bytes) in loaded {
        files_loaded.push(path);
        faces.push(Cow::Owned(bytes));
    }

    let mut report = register_font_bytes(cx, faces)?;
    report.files_loaded = files_loaded;
    report.skipped_non_ttf = skipped;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_sfnt_headers_and_rejects_woff2() {
        assert!(is_valid_sfnt_font(&[0x00, 0x01, 0x00, 0x00, 0x00]));
        assert!(is_valid_sfnt_font(b"OTTO\x00\x0c"));
        assert!(is_valid_sfnt_font(b"true\x00\x0c"));
        assert!(is_valid_sfnt_font(b"ttcf\x00\x01"));
        assert!(!is_valid_sfnt_font(b"wOF2\x00\x01"));
        assert!(!is_valid_sfnt_font(b"abc"));
    }

    #[test]
    fn collects_workspace_dashboard_ttfs_and_skips_woff2() {
        let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root")
            .to_path_buf();
        let dirs = default_font_search_dirs(Some(&workspace_root));
        let (loaded, _skipped) = collect_bundled_font_files(&dirs);
        assert!(
            !loaded.is_empty(),
            "expected workspace Inter / Plus Jakarta Sans / DM Mono TTF files in {dirs:?}"
        );
        assert!(loaded.iter().all(|(_, bytes)| is_valid_sfnt_font(bytes)));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn resolves_dashboard_font_families_with_fallbacks() {
        let available = vec![
            "Plus Jakarta Sans".to_string(),
            "DM Mono".to_string(),
            "Inter".to_string(),
        ];
        assert_eq!(
            resolve_family(&available, "Plus Jakarta", FONT_FAMILY_DISPLAY).as_ref(),
            "Plus Jakarta Sans"
        );
        assert_eq!(
            resolve_family(&available, "DM Mono", FONT_FAMILY_DM_MONO).as_ref(),
            "DM Mono"
        );
        assert_eq!(
            resolve_family(&available, "JetBrains Mono", FONT_FAMILY_JETBRAINS_MONO).as_ref(),
            "JetBrains Mono"
        );
        assert_eq!(
            resolve_family(&available, "Inter", FONT_FAMILY_INTER).as_ref(),
            "Inter"
        );
    }
}
