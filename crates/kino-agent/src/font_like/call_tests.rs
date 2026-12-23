//! Tests of `font_like` through whole agent calls.

use serde_json::{Value, json};

use crate::test_support::TempWorkspace;
use crate::{CallerContext, ToolVerb};

#[tokio::test]
async fn library_fonts_like_ranks_installed_faces_by_the_lettering() {
    let ws = TempWorkspace::new("fonts-like");
    let svc = ws.service();
    let picture = ws.dir.join("title.png");
    crate::font_like::tests::drawn("HAMBURGEFONS", 700.0)
        .save(&picture)
        .expect("picture");
    let like = |input: Value| {
        let svc = &svc;
        async move {
            svc.call(ToolVerb::Library, input, CallerContext::for_channel("test"))
                .await
        }
    };
    let found = like(json!({ "topic": "fonts", "like": picture.to_string_lossy(), "count": 3 }))
        .await
        .expect("fonts like");
    let first = found.text.lines().nth(2).unwrap_or_default();
    assert!(
        found.text.starts_with(&format!(
            "fonts like the lettering in {}",
            picture.display()
        )),
        "{}",
        found.text
    );
    assert!(
        found
            .text
            .contains("the largest of 1 lettering box kino found"),
        "{}",
        found.text
    );
    assert!(
        first.starts_with("1. Inter 700 (distance "),
        "{}",
        found.text
    );
    assert!(
        first.ends_with("set_font {layerIds:[\"<layer>\"], family:\"Inter\", weight:700}"),
        "{first}"
    );
    assert!(
        found.text.contains("faces measured on \"HAMBURGEFONS\""),
        "{}",
        found.text
    );
    assert_eq!(found.data["fonts"].as_array().map(Vec::len), Some(3));
    // A relative path is refused with the original's words.
    let wrong = like(json!({ "topic": "fonts", "like": "title.png" })).await;
    let error = wrong.err().map(|e| e.to_string()).unwrap_or_default();
    assert!(
        error.contains("like takes an absolute path of a picture"),
        "{error}"
    );
}
