//! Puts every picture in `whats-new/` into the app, by file name (see `src/whats_new.rs`).

use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=whats-new");
    let var = |name| std::env::var(name).expect("cargo sets it");
    let folder = Path::new(&var("CARGO_MANIFEST_DIR")).join("whats-new");
    let mut files: Vec<_> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jpg"))
        .collect();
    files.sort();
    let table: String = files
        .iter()
        .map(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            format!("({name:?}, include_bytes!({path:?}) as &[u8]),\n")
        })
        .collect();
    let out = Path::new(&var("OUT_DIR")).join("whats_new_pictures.rs");
    std::fs::write(out, format!("&[\n{table}]")).expect("write the picture table");
}
