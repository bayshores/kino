//! The files that ship with the program: where an installed kino finds them.

use std::path::{Path, PathBuf};

/// Where an installed program keeps its files, from the folder above the program's own: the Mac
/// app's `Contents/Resources`, or `<prefix>/share/kino/resources` for `<prefix>/bin/kino`. Not
/// `share/kino` itself: with the prefix `~/.local` that folder also holds the person's projects.
/// `scripts/package-linux.sh` makes the second one.
const RESOURCE_FOLDERS: [&str; 2] = ["Resources", "share/kino/resources"];

/// The folder of files that ships with the program at `program`, also when that is a link to it.
pub fn resources_dir_of(program: &Path) -> Option<PathBuf> {
    let program = program.canonicalize().ok()?;
    let above = program.parent()?.parent()?;
    RESOURCE_FOLDERS
        .iter()
        .map(|folder| above.join(folder))
        .find(|folder| folder.is_dir())
}

/// The folder of files that ships with this program. `None` for a build run in place.
pub fn resources_dir() -> Option<PathBuf> {
    resources_dir_of(&std::env::current_exe().ok()?)
}

/// A file kino ships in `assets/` (such as `sound-library.json`): the one in [`resources_dir`],
/// else the workspace's `assets/<name>`, else the `assets/<name>` of the checkout this binary was
/// built from (a build run in place).
pub fn discover_asset(name: &str, workspace_root: Option<&Path>) -> Option<PathBuf> {
    let bundled = resources_dir().map(|folder| folder.join(name));
    let workspace = workspace_root.map(|root| root.join("assets").join(name));
    let built = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets")
        .join(name);
    [bundled, workspace, Some(built)]
        .into_iter()
        .flatten()
        .find(|file| file.is_file())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// The Mac app and an installed Linux program each find their own files, also through a link.
    #[test]
    fn an_installed_program_finds_its_files_also_through_a_link() {
        let base =
            std::env::temp_dir().join(format!("kino-platform-installed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let base = base.canonicalize().unwrap();
        for (program, files) in [
            (
                "kino.app/Contents/MacOS/kino",
                "kino.app/Contents/Resources",
            ),
            ("prefix/bin/kino", "prefix/share/kino/resources"),
        ] {
            let (program, files) = (base.join(program), base.join(files));
            std::fs::create_dir_all(program.parent().unwrap()).unwrap();
            std::fs::write(&program, b"program").unwrap();
            assert_eq!(resources_dir_of(&program), None);

            std::fs::create_dir_all(&files).unwrap();
            let link = base.join("link");
            let _ = std::fs::remove_file(&link);
            std::os::unix::fs::symlink(&program, &link).unwrap();
            assert_eq!(resources_dir_of(&program), Some(files.clone()));
            assert_eq!(resources_dir_of(&link), Some(files));
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
