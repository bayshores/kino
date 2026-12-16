//! Differential parity tests comparing Node JS `engine/quality/` against the Rust
//! `kino-quality` crate: exact 155-rule catalog parity + live golden-scene findings,
//! signatures (`layoutSignature`, `structureSignature`, `typeSignature`), and technique detection.

use std::collections::{BTreeMap, BTreeSet};

use kino_parity::{
    assert_json_approx_eq, eval_node_json, eval_node_json_with_stdin, js_reference_root,
};
use kino_quality::{
    CheckContext, CheckViewOptions, RULES, SILENCED_BY, TASTE_RULES, create_check_view,
    layout_signature, run_data_quality, structure_signature, techniques_used, type_signature,
};
use kino_schema::{Document, parse_document_value};
use kino_text::{FontRegistrationMetadata, FontRegistry, FontStyle};
use serde_json::{Value, json};

fn bundled_font_registry() -> FontRegistry {
    let fonts_dir = js_reference_root().join("assets").join("fonts");
    let mut reg = FontRegistry::new();
    for (file, family, weight, style) in [
        ("Inter-400.ttf", "Inter", 400.0, FontStyle::Normal),
        ("Inter-500.ttf", "Inter", 500.0, FontStyle::Normal),
        ("Inter-600.ttf", "Inter", 600.0, FontStyle::Normal),
        ("Inter-700.ttf", "Inter", 700.0, FontStyle::Normal),
    ] {
        let path = fonts_dir.join(file);
        if path.exists() {
            reg.register_file(
                path,
                FontRegistrationMetadata {
                    family: Some(family.to_string()),
                    weight: Some(weight),
                    style: Some(style),
                    ..Default::default()
                },
            )
            .expect("load bundled font");
        }
    }
    reg
}

#[test]
fn quality_rule_catalog_all_155_parity() {
    let script = r#"
import { RULES, TASTE_RULES, SILENCED_BY, FINAL_GATES } from "./engine/quality/index.js";

const rules = RULES.map((r) => ({
  code: r.code,
  severity: r.level,
  needsPixels: Boolean(r.pixels),
  finalOnly: Boolean(r.final),
  askOnly: Boolean(r.askOnly),
  unlisted: Boolean(r.unlisted),
})).sort((a, b) => a.code.localeCompare(b.code));

const silencedBy = Object.fromEntries(
  Object.entries(SILENCED_BY)
    .map(([k, v]) => [k, [...v].sort()])
    .sort(([a], [b]) => a.localeCompare(b))
);

console.log(JSON.stringify({
  count: rules.length,
  rules,
  tasteRules: [...TASTE_RULES].sort(),
  finalGates: [...FINAL_GATES].sort(),
  silencedBy,
}));
"#;

    let node_out = eval_node_json(script).expect("Node quality catalog should succeed");

    let mut rust_rules: Vec<Value> = RULES
        .iter()
        .map(|r| {
            json!({
                "code": r.code,
                "severity": r.severity.as_str(),
                "needsPixels": r.needs_pixels,
                "finalOnly": r.final_only,
                "askOnly": r.ask_only,
                "unlisted": r.unlisted,
            })
        })
        .collect();
    rust_rules.sort_by(|a, b| a["code"].as_str().unwrap().cmp(b["code"].as_str().unwrap()));

    let mut rust_taste: Vec<&str> = TASTE_RULES.to_vec();
    rust_taste.sort_unstable();

    let mut rust_final: Vec<&str> = kino_quality::FINAL_GATES.to_vec();
    rust_final.sort_unstable();

    let mut rust_silenced: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for &(code, deps) in SILENCED_BY {
        let mut sorted = deps.to_vec();
        sorted.sort_unstable();
        rust_silenced.insert(code, sorted);
    }

    assert_eq!(RULES.len(), 155, "expected exact 155 quality rules");
    let rust_out = json!({
        "count": RULES.len(),
        "rules": rust_rules,
        "tasteRules": rust_taste,
        "finalGates": rust_final,
        "silencedBy": rust_silenced,
    });

    assert_json_approx_eq(&node_out, &rust_out, 0.0, "quality_catalog")
        .expect("155-rule catalog parity between engine/quality/index.js and kino-quality");
}

#[test]
fn quality_golden_scenes_findings_signatures_and_techniques_parity() {
    let scene_names = vec![
        "rectangle-corners",
        "ellipse-arcs",
        "stars",
        "vector-paths",
        "trim-paths",
        "text-layout",
        "text-effects",
        "text-change",
        "counter",
        "gradients",
        "stroke-alignment",
        "shadow-blur",
        "blend-modes",
        "masks",
        "group-clipping",
        "component-override",
        "motion-paths",
        "reveals",
        "easings",
        "stagger",
        "playback-visibility",
        "nested-transforms",
        "caption-pop",
        "blur-effects",
        "edge-effects",
        "move-push-through-type",
        "move-tile-ring",
    ];

    let script = r#"
import fs from "node:fs";
import { FontRegistry } from "./engine/fonts.js";
import { parseDocument } from "./engine/model.js";
import { createCheckView, runDataQuality } from "./engine/quality/index.js";
import { layoutSignature } from "./engine/quality/layoutSignature.js";
import { structureSignature } from "./engine/quality/structureSignature.js";
import { typeSignature } from "./engine/quality/typeSignature.js";
import { techniquesUsed } from "./engine/quality/techniques.js";
import { scenes } from "./tests/golden/scenes.mjs";

const names = new Set(JSON.parse(fs.readFileSync(0, "utf8")));
const fonts = new FontRegistry();
for (const [file, weight] of [
  ["Inter-400.ttf", 400],
  ["Inter-500.ttf", 500],
  ["Inter-600.ttf", 600],
  ["Inter-700.ttf", 700],
]) {
  const bytes = fs.readFileSync(`./assets/fonts/${file}`);
  fonts.register(bytes, { family: "Inter", weight, style: "normal" });
}
const out = [];

for (const s of scenes) {
  if (!names.has(s.name)) continue;
  const doc = parseDocument(JSON.stringify(s.document));
  const sceneId = doc.scenes[0].id;
  const view = createCheckView(doc, sceneId, { fonts });
  const res = runDataQuality(view);
  const findings = res.findings
    .map((f) => ({ rule: f.rule, severity: f.severity }))
    .sort((a, b) => a.rule.localeCompare(b.rule) || a.severity.localeCompare(b.severity));
  const mid = (doc.scenes[0].duration || 1) * 0.5;
  const ls = layoutSignature(view, mid);
  const ss = structureSignature(view);
  const ts = typeSignature(view);
  const tech = techniquesUsed(view);
  const techCounts = Object.fromEntries(
    Object.entries(tech)
      .map(([k, v]) => [k, Array.isArray(v) ? v.length : 1])
      .sort(([a], [b]) => a.localeCompare(b))
  );
  out.push({
    name: s.name,
    document: doc,
    findings,
    layoutSignature: ls,
    structureSignature: ss,
    typeSignature: ts,
    techniques: techCounts,
  });
}

console.log(JSON.stringify(out));
"#;

    let node_scenes = eval_node_json_with_stdin(script, &json!(scene_names))
        .expect("Node golden scenes quality check should succeed");
    let entries = node_scenes.as_array().expect("Node output array");
    assert_eq!(
        entries.len(),
        scene_names.len(),
        "all requested golden scenes must be found"
    );

    let fonts = bundled_font_registry();
    let mut mismatches: Vec<String> = Vec::new();

    for entry in entries {
        let name = entry["name"].as_str().unwrap();
        let doc: Document = parse_document_value(entry["document"].clone())
            .unwrap_or_else(|e| panic!("parse golden scene `{name}`: {e}"));
        let scene_id = doc.scenes[0].id.clone();

        let view_opts = CheckViewOptions {
            fonts: Some(&fonts),
            fps: None,
            reuse: true,
        };
        let view = create_check_view(&doc, &scene_id, &view_opts)
            .unwrap_or_else(|e| panic!("create_check_view `{name}`: {e}"));

        let ctx = CheckContext::default();
        let waivers = doc.check_waivers.as_deref().unwrap_or(&[]);
        let report = run_data_quality(&view, None, &ctx, waivers);

        let mut rust_findings: Vec<Value> = report
            .findings
            .iter()
            .map(|f| json!({ "rule": f.rule, "severity": f.severity.as_str() }))
            .collect();
        rust_findings.sort_by(|a, b| {
            a["rule"]
                .as_str()
                .unwrap()
                .cmp(b["rule"].as_str().unwrap())
                .then_with(|| {
                    a["severity"]
                        .as_str()
                        .unwrap()
                        .cmp(b["severity"].as_str().unwrap())
                })
        });

        let mid = doc.scenes[0].duration.max(1e-6) * 0.5;
        let rust_ls = serde_json::to_value(layout_signature(&view, mid, None)).unwrap();
        let rust_ss = serde_json::to_value(structure_signature(&view, &[], &[])).unwrap();
        let rust_ts = serde_json::to_value(type_signature(&view, None)).unwrap();
        let rust_tech_map = techniques_used(&view);
        let rust_tech: BTreeMap<String, usize> = rust_tech_map
            .into_iter()
            .map(|(k, v)| (k, v.len()))
            .collect();

        let node_findings = &entry["findings"];
        if let Err(err) = assert_json_approx_eq(
            node_findings,
            &json!(rust_findings),
            0.0,
            &format!("{name}.findings"),
        ) {
            let node_rules: BTreeSet<&str> = node_findings
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v["rule"].as_str().unwrap())
                .collect();
            let rust_rules: BTreeSet<&str> = rust_findings
                .iter()
                .map(|v| v["rule"].as_str().unwrap())
                .collect();
            mismatches.push(format!(
                "FINDINGS {name}: {err}\n  node={node_findings}\n  rust={}\n  node_only={:?} rust_only={:?}",
                json!(rust_findings),
                node_rules.difference(&rust_rules).collect::<Vec<_>>(),
                rust_rules.difference(&node_rules).collect::<Vec<_>>()
            ));
        }

        if let Err(err) = assert_json_approx_eq(
            &entry["layoutSignature"],
            &rust_ls,
            1e-2,
            &format!("{name}.layoutSignature"),
        ) {
            mismatches.push(format!(
                "LAYOUT_SIG {name}: {err}\n  node={}\n  rust={rust_ls}",
                entry["layoutSignature"]
            ));
        }

        if let Err(err) = assert_json_approx_eq(
            &entry["structureSignature"],
            &rust_ss,
            1e-2,
            &format!("{name}.structureSignature"),
        ) {
            mismatches.push(format!(
                "STRUCT_SIG {name}: {err}\n  node={}\n  rust={rust_ss}",
                entry["structureSignature"]
            ));
        }

        if let Err(err) = assert_json_approx_eq(
            &entry["typeSignature"],
            &rust_ts,
            1e-2,
            &format!("{name}.typeSignature"),
        ) {
            mismatches.push(format!(
                "TYPE_SIG {name}: {err}\n  node={}\n  rust={rust_ts}",
                entry["typeSignature"]
            ));
        }

        if let Err(err) = assert_json_approx_eq(
            &entry["techniques"],
            &json!(rust_tech),
            0.0,
            &format!("{name}.techniques"),
        ) {
            mismatches.push(format!(
                "TECHNIQUES {name}: {err}\n  node={}\n  rust={}",
                entry["techniques"],
                json!(rust_tech)
            ));
        }
    }

    assert!(
        mismatches.is_empty(),
        "Quality parity mismatches across {} golden scenes ({} issues):\n{}",
        entries.len(),
        mismatches.len(),
        mismatches.join("\n\n")
    );
}
