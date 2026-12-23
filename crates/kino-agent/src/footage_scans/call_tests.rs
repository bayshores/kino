//! Tests of `footage_scans` through whole agent calls.

use serde_json::json;

use crate::test_support::TempWorkspace;

#[test]
fn footage_scans_are_kept_read_and_pruned_least_recently_used_first() {
    use crate::footage_scans::{
        SCAN_VERSION, keep_scan, prune_scans, read_scan, scan_id_of, scans_folder,
    };
    let ws = TempWorkspace::new("scans");
    let folder = scans_folder(&ws.dir);
    let scan = |id: &str| json!({ "version": SCAN_VERSION, "id": id, "shots": [{ "n": 1 }] });
    for id in ["a", "b", "c"] {
        assert!(
            keep_scan(&ws.dir, id, &scan(id), &[])
                .expect("kept")
                .is_empty()
        );
    }
    std::fs::write(folder.join("b.jpg"), b"sheet").expect("sheet");
    assert!(keep_scan(&ws.dir, "../x", &scan("x"), &[]).is_err());
    assert_eq!(scan_id_of("clip:c"), "c");
    // Used times: a oldest, then b, then c.
    let at = |id: &str, seconds: u64| {
        let file = std::fs::File::options()
            .write(true)
            .open(folder.join(format!("{id}.json")))
            .expect("open");
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
        file.set_modified(time).expect("mtime");
    };
    at("a", 100);
    at("b", 200);
    at("c", 300);
    // Over 2 files: b goes whole (its sheet too), a is kept, and then the folder fits.
    assert_eq!(prune_scans(&ws.dir, &["a".to_string()], 2, u64::MAX), ["b"]);
    assert!(!folder.join("b.jpg").exists());
    // Reading a marks it used, so c is now the least recently used.
    assert_eq!(read_scan(&ws.dir, "a").expect("a")["id"], "a");
    assert_eq!(prune_scans(&ws.dir, &[], 1, u64::MAX), ["c"]);
    assert!(read_scan(&ws.dir, "c").is_none());
    // A changed file is parsed again, not served from memory.
    std::fs::write(folder.join("a.json"), b"{\"id\":\"a2\",\"shots\":[]}").expect("rewrite");
    assert_eq!(read_scan(&ws.dir, "a").expect("a")["id"], "a2");
}
