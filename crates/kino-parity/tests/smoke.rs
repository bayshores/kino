use kino_parity::{assert_json_approx_eq, eval_node_json, repo_root};
use kino_schema::ProjectStub;
use serde_json::json;

#[test]
fn parity_harness_wires_crates_and_node_runtime() {
    assert!(repo_root().join("engine").is_dir());

    let stub_json = r#"{"id":"p1","name":"Parity Smoke","width":1920,"height":1080,"fps":30.0}"#;
    let parsed = ProjectStub::from_json(stub_json).expect("ProjectStub should parse");
    assert_eq!(parsed.width, 1920);
    assert_eq!(parsed.height, 1080);

    let node_val = eval_node_json("console.log(JSON.stringify({ ok: true, value: 1 + 2 }))")
        .expect("node should evaluate JSON");
    assert_json_approx_eq(&node_val, &json!({ "ok": true, "value": 3.0 }), 1e-9, "$")
        .expect("JSON values should match within tolerance");
}
