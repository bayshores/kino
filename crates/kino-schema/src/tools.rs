//! Where FFmpeg and FFprobe live. One lookup for every crate that runs them.

use std::path::{Path, PathBuf};

/// The program to run for `name` ("ffmpeg" or "ffprobe"), first match wins:
/// 1. `KINO_FFMPEG` / `KINO_FFPROBE` (or the older `OPEN_MOTION_` names),
/// 2. the copy inside the Mac app (`Contents/Helpers`),
/// 3. the plain name when `PATH` has it,
/// 4. Homebrew's folders: an app opened from Finder does not get the shell's `PATH`.
pub fn media_tool(name: &str) -> PathBuf {
    let upper = name.to_ascii_uppercase();
    for key in [format!("KINO_{upper}"), format!("OPEN_MOTION_{upper}")] {
        if let Some(value) = std::env::var_os(key).filter(|v| !v.is_empty()) {
            return PathBuf::from(value);
        }
    }
    let helper = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.canonicalize().ok())
        .and_then(|exe| bundled_tool(&exe, name));
    if let Some(path) = helper {
        return path;
    }
    let on_path = std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()));
    if !on_path {
        for dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
            let candidate = Path::new(dir).join(name);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    PathBuf::from(name)
}

/// `kino.app/Contents/Helpers/<name>` for a program anywhere under `kino.app/Contents`.
fn bundled_tool(exe: &Path, name: &str) -> Option<PathBuf> {
    exe.ancestors()
        .find(|dir| dir.file_name().is_some_and(|n| n == "Contents"))
        .map(|contents| contents.join("Helpers").join(name))
        .filter(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_uses_its_own_copy() {
        let root = std::env::temp_dir().join(format!("kino-tools-{}", std::process::id()));
        let contents = root.join("kino.app/Contents");
        std::fs::create_dir_all(contents.join("Helpers")).unwrap();
        std::fs::write(contents.join("Helpers/ffmpeg"), b"x").unwrap();
        let exe = contents.join("MacOS/kino");
        assert_eq!(
            bundled_tool(&exe, "ffmpeg"),
            Some(contents.join("Helpers/ffmpeg"))
        );
        assert_eq!(bundled_tool(&exe, "ffprobe"), None);
        assert_eq!(bundled_tool(Path::new("/usr/bin/kino"), "ffmpeg"), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A plain "ffmpeg" works in a terminal and fails in the Mac app, so no code may use one.
    /// Tests may: they run where the tools are on `PATH`.
    #[test]
    fn every_ffmpeg_call_asks_media_tool() {
        fn scan(dir: &Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if path.is_dir() {
                    if name != "tests" && name != "target" {
                        scan(&path, found);
                    }
                } else if name.ends_with(".rs") && !name.ends_with("tests.rs") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    let code = text.split("#[cfg(test)]\nmod ").next().unwrap_or_default();
                    for (at, line) in code.lines().enumerate() {
                        if ["ffmpeg", "ffprobe"]
                            .iter()
                            .any(|tool| line.contains(&format!("Command::new(\"{tool}\")")))
                        {
                            found.push(format!("{}:{}", path.display(), at + 1));
                        }
                    }
                }
            }
        }
        let mut found = Vec::new();
        scan(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join(".."),
            &mut found,
        );
        assert!(
            found.is_empty(),
            "use kino_schema::tools::media_tool: {found:?}"
        );
    }
}
