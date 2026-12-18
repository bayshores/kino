use kino_parity::{assert_json_approx_eq, fixtures_dir, read_fixture_json_gz, repo_root};
use kino_schema::ProjectStub;
use serde_json::json;

#[test]
fn parity_harness_wires_crates_and_frozen_fixtures() {
    assert!(repo_root().join("crates").is_dir());
    assert!(fixtures_dir().is_dir());

    let stub_json = r#"{"id":"p1","name":"Parity Smoke","width":1920,"height":1080,"fps":30.0}"#;
    let parsed = ProjectStub::from_json(stub_json).expect("ProjectStub should parse");
    assert_eq!(parsed.width, 1920);
    assert_eq!(parsed.height, 1080);

    let golden = read_fixture_json_gz("golden_all.json.gz");
    assert!(
        golden.as_array().is_some_and(|arr| arr.len() >= 38),
        "frozen golden_all.json.gz should contain at least 38 scenes"
    );

    assert_json_approx_eq(
        &json!({ "ok": true, "value": 3 }),
        &json!({ "ok": true, "value": 3.0 }),
        1e-9,
        "$",
    )
    .expect("JSON values should match within tolerance");
}
