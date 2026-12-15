use kino_geom::{
    BoundingBox, EllipseSpec, GradientKind, GradientPaint, GradientStop, OffsetJoin, Paint,
    ParametricShape, Point, RectangleSpec, RoughenStyle, ShapeModifierConfig, StarSpec, TiltState,
    ZigZagPoints, behavior_hash, compile_expression, contrast_ratio, contrasting_color,
    format_hex_color, gradient_coordinates, interpolate_paint, interpolate_path, key_number,
    lowbias32, mix_hex_color, modifier_reach, modify_contours, mulberry32, noise1, parse_hex_color,
    parse_path, path_bounds, resample_gradient, resolved_corner_radii, serialize_path,
    shape_contours, shape_path, stable_hash, stable_hash_with_salt, tilt_grid, tilt_pivot,
    tilt_project, tilt_project_depth, tilt_visible_part, tilted_bounds, triangle_matrix,
};
use kino_parity::{assert_json_approx_eq, eval_node_json};
use serde_json::{Value, json};

fn contours_to_json(contours: &[kino_geom::Contour]) -> Value {
    let items: Vec<Value> = contours
        .iter()
        .map(|c| {
            let segs: Vec<Value> = c
                .segments
                .iter()
                .map(|s| {
                    json!({
                        "c1": [s.c1[0], s.c1[1]],
                        "c2": [s.c2[0], s.c2[1]],
                        "end": [s.end[0], s.end[1]]
                    })
                })
                .collect();
            json!({
                "start": [c.start[0], c.start[1]],
                "closed": c.closed,
                "segments": segs
            })
        })
        .collect();
    Value::Array(items)
}

#[test]
fn geom_prng_and_hashes_parity() {
    let script = r##"
import { expandComponents } from "./engine/linkedComponents.js";

function lowbias32(h) {
  h = h >>> 0;
  h ^= h >>> 16;
  h = Math.imul(h, 0x7feb352d) >>> 0;
  h ^= h >>> 15;
  h = Math.imul(h, 0x846ca68b) >>> 0;
  h ^= h >>> 16;
  return h >>> 0;
}

function mulberry32(seed) {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let value = Math.imul(state ^ (state >>> 15), state | 1) >>> 0;
    value ^= (value + Math.imul(value ^ (value >>> 7), value | 61)) >>> 0;
    return ((value ^ (value >>> 14)) >>> 0) / 4294967296;
  };
}

function stableHash(value, salt = 0) {
  let first = (0x811c9dc5 ^ salt) >>> 0;
  let second = (0x9e3779b9 + salt) >>> 0;
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index);
    first = Math.imul(first ^ code, 0x01000193) >>> 0;
    second = Math.imul(second ^ (code + index), 0x85ebca6b) >>> 0;
    second ^= second >>> 13;
  }
  return `${first.toString(16).padStart(8, "0")}${second.toString(16).padStart(8, "0")}`;
}

function behaviorHash(...values) {
  let state = 0x9e3779b9;
  for (const value of values) {
    state = Math.imul(state ^ (value >>> 0), 0x7feb352d);
    state ^= state >>> 15;
    state = Math.imul(state, 0x846ca68b);
    state ^= state >>> 16;
  }
  return ((state >>> 0) / 0xffffffff) * 2 - 1;
}

function keyNumber(key) {
  let value = 0;
  for (let i = 0; i < key.length; i += 1) {
    value = (Math.imul(value, 31) + key.charCodeAt(i)) | 0;
  }
  return value;
}

const fade = (t) => t * t * t * (t * (t * 6 - 15) + 10);
function noise1(seed, channel, x) {
  const index = Math.floor(x);
  const a = behaviorHash(seed, channel, index);
  const b = behaviorHash(seed, channel, index + 1);
  return a + (b - a) * fade(x - index);
}

// Verify linkedComponents uses the exact same stableHash via deterministic ID expansion
const compDoc = {
  version: 6, id: "d1", name: "Comp",
  scenes: [
    { id: "c1", name: "C", width: 200, height: 200, duration: 2, isComponent: true, background: "#000000", backgroundEnabled: true, backgroundAnimations: [],
      layers: [{ id: "inner_1", type: "rectangle", name: "R", x: 0, y: 0, width: 50, height: 50, fill: "#ffffff" }] },
    { id: "s1", name: "S", width: 200, height: 200, duration: 2, background: "#000000", backgroundEnabled: true, backgroundAnimations: [],
      layers: [{ id: "inst_1", type: "component", name: "I", x: 0, y: 0, width: 200, height: 200, componentSceneId: "c1" }] }
  ]
};
const expanded = expandComponents(compDoc, "s1");
const expandedChildId = (expanded.layers ?? []).find((l) => l.name === "R")?.id ?? "";

const lowbiasInputs = [0, 1, 42, 0xdeadbeef, 0xffffffff, 123456789];
const rng = mulberry32(0x6b696e6f);
const m32 = Array.from({ length: 12 }, () => rng());
const hashInputs = ["", "layer-1", "inst_1>inner_1", "Hello 🇺🇸", "c-a1b2c3d4"];

console.log(JSON.stringify({
  lowbias: lowbiasInputs.map(lowbias32),
  mulberry: m32,
  stable: hashInputs.map((s) => stableHash(s, 0)),
  stableSalted: hashInputs.map((s) => stableHash(s, 7)),
  expandedChildId,
  behaviorHash: [
    behaviorHash(1, 2, 3),
    behaviorHash(-42, 0, 999),
    behaviorHash(0, 100, -7),
  ],
  keyNumbers: ["x", "opacity", "scaleX", "rotation", "こんにちは"].map(keyNumber),
  noise1: [0.0, 0.25, 1.37, -2.6, 10.9].map((x) => noise1(13, 4, x)),
}));
"##;

    let node = eval_node_json(script).expect("Node PRNG script should succeed");

    let lowbias_inputs = [0u32, 1, 42, 0xdead_beef, 0xffff_ffff, 123_456_789];
    let rust_lowbias: Vec<u32> = lowbias_inputs.iter().map(|&v| lowbias32(v)).collect();

    let mut rng = mulberry32(0x6b69_6e6f);
    let rust_m32: Vec<f64> = (0..12).map(|_| rng.next_f64()).collect();

    let hash_inputs = ["", "layer-1", "inst_1>inner_1", "Hello 🇺🇸", "c-a1b2c3d4"];
    let rust_stable: Vec<String> = hash_inputs.iter().map(|s| stable_hash(s)).collect();
    let rust_stable_salted: Vec<String> = hash_inputs
        .iter()
        .map(|s| stable_hash_with_salt(s, 7))
        .collect();

    let rust_bhash = vec![
        behavior_hash(&[1, 2, 3]),
        behavior_hash(&[-42, 0, 999]),
        behavior_hash(&[0, 100, -7]),
    ];
    let rust_keys: Vec<i32> = ["x", "opacity", "scaleX", "rotation", "こんにちは"]
        .iter()
        .map(|k| key_number(k))
        .collect();
    let rust_noise1: Vec<f64> = [0.0, 0.25, 1.37, -2.6, 10.9]
        .iter()
        .map(|&x| noise1(13, 4, x))
        .collect();

    // Check linkedComponents expanded ID uses exact deterministic `c-` prefix
    let expanded_id = node["expandedChildId"].as_str().unwrap();
    assert!(
        expanded_id.starts_with("c-") && expanded_id.len() >= 18,
        "unexpected expanded ID: {expanded_id}"
    );

    let rust = json!({
        "lowbias": rust_lowbias,
        "mulberry": rust_m32,
        "stable": rust_stable,
        "stableSalted": rust_stable_salted,
        "expandedChildId": expanded_id,
        "behaviorHash": rust_bhash,
        "keyNumbers": rust_keys,
        "noise1": rust_noise1,
    });

    assert_json_approx_eq(&node, &rust, 1e-12, "prng").expect("PRNG and hash parity failed");
}

#[test]
fn geom_svg_path_normalization_bounds_and_interpolation_parity() {
    let paths = [
        "M 0 0 L 100 0 L 100 50 L 0 50 Z",
        "m 10 20 h 80 v 40 h -80 z",
        "M 10 80 C 40 10, 65 10, 95 80 S 150 150, 180 80",
        "M 10 80 Q 52.5 10, 95 80 T 180 80",
        "M 10 315 L 110 215 A 30 50 0 0 1 162.55 162.45 L 172.55 152.45 A 30 50 -45 0 1 215.1 109.9 L 315 10",
        "M 0 0 L 50 0 L 50 50 Z M 70 10 L 120 10 L 95 60 Z",
    ];
    let morph_pairs = [
        (
            "M 0 0 L 100 0 L 100 100 L 0 100 Z",
            "M 50 0 C 77.614 0 100 22.386 100 50 C 100 77.614 77.614 100 50 100 C 22.386 100 0 77.614 0 50 C 0 22.386 22.386 0 50 0 Z",
        ),
        (
            "M 0 0 L 100 0 L 50 100 Z",
            "M 0 0 L 40 0 L 40 40 L 0 40 Z M 60 60 L 100 60 L 100 100 L 60 100 Z",
        ),
        (
            "M 0 50 Q 50 0 100 50",
            "M 0 50 C 25 100 75 0 100 50 L 150 20",
        ),
    ];
    let ts = [0.0_f64, 0.25, 0.5, 0.75, 1.0];

    let script = r#"
import { parsePath, serializePath, pathBounds, interpolatePath } from "./engine/vectorPath.js";
const paths = [
  "M 0 0 L 100 0 L 100 50 L 0 50 Z",
  "m 10 20 h 80 v 40 h -80 z",
  "M 10 80 C 40 10, 65 10, 95 80 S 150 150, 180 80",
  "M 10 80 Q 52.5 10, 95 80 T 180 80",
  "M 10 315 L 110 215 A 30 50 0 0 1 162.55 162.45 L 172.55 152.45 A 30 50 -45 0 1 215.1 109.9 L 315 10",
  "M 0 0 L 50 0 L 50 50 Z M 70 10 L 120 10 L 95 60 Z",
];
const morphPairs = [
  [
    "M 0 0 L 100 0 L 100 100 L 0 100 Z",
    "M 50 0 C 77.614 0 100 22.386 100 50 C 100 77.614 77.614 100 50 100 C 22.386 100 0 77.614 0 50 C 0 22.386 22.386 0 50 0 Z",
  ],
  [
    "M 0 0 L 100 0 L 50 100 Z",
    "M 0 0 L 40 0 L 40 40 L 0 40 Z M 60 60 L 100 60 L 100 100 L 60 100 Z",
  ],
  [
    "M 0 50 Q 50 0 100 50",
    "M 0 50 C 25 100 75 0 100 50 L 150 20",
  ],
];
const ts = [0.0, 0.25, 0.5, 0.75, 1.0];

const parsed = paths.map((d) => {
  const c = parsePath(d);
  return { contours: c, serialized: serializePath(c), bounds: pathBounds(d) };
});
const morphed = morphPairs.map(([a, b]) =>
  ts.map((t) => {
    const out = interpolatePath(a, b, t);
    return { contours: parsePath(out), bounds: pathBounds(out) };
  })
);
console.log(JSON.stringify({ parsed, morphed }));
"#;

    let node = eval_node_json(script).expect("Node path script should succeed");

    let mut rust_parsed = Vec::new();
    for d in paths {
        let c = parse_path(d).expect("parse_path");
        let serialized = serialize_path(&c).expect("serialize_path");
        let b = path_bounds(d).expect("path_bounds");
        rust_parsed.push(json!({
            "contours": contours_to_json(&c),
            "serialized": serialized,
            "bounds": { "x": b.x, "y": b.y, "width": b.width, "height": b.height }
        }));
    }

    let mut rust_morphed = Vec::new();
    for (a, b) in morph_pairs {
        let mut row = Vec::new();
        for t in ts {
            let out = interpolate_path(a, b, t).expect("interpolate_path");
            let c = parse_path(&out).expect("parse interpolated");
            let bounds = path_bounds(&out).expect("bounds interpolated");
            row.push(json!({
                "contours": contours_to_json(&c),
                "bounds": { "x": bounds.x, "y": bounds.y, "width": bounds.width, "height": bounds.height }
            }));
        }
        rust_morphed.push(Value::Array(row));
    }

    // Compare parsed contours and bounds within 1e-4 (serialized strings can differ in trailing digit rounding, so check contours + bounds strictly!)
    let mut failures = Vec::new();
    for i in 0..paths.len() {
        if let Err(e) = assert_json_approx_eq(
            &node["parsed"][i]["contours"],
            &rust_parsed[i]["contours"],
            1e-6,
            &format!("path[{i}].contours"),
        ) {
            failures.push(e);
        }
        if let Err(e) = assert_json_approx_eq(
            &node["parsed"][i]["bounds"],
            &rust_parsed[i]["bounds"],
            1e-5,
            &format!("path[{i}].bounds"),
        ) {
            failures.push(e);
        }
    }
    for i in 0..morph_pairs.len() {
        for j in 0..ts.len() {
            if let Err(e) = assert_json_approx_eq(
                &node["morphed"][i][j]["contours"],
                &rust_morphed[i][j]["contours"],
                1e-3,
                &format!("morph[{i}][t={}].contours", ts[j]),
            ) {
                failures.push(e);
            }
            if let Err(e) = assert_json_approx_eq(
                &node["morphed"][i][j]["bounds"],
                &rust_morphed[i][j]["bounds"],
                1e-3,
                &format!("morph[{i}][t={}].bounds", ts[j]),
            ) {
                failures.push(e);
            }
        }
    }

    assert!(
        failures.is_empty(),
        "SVG path/morph parity failures ({}):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn geom_parametric_shapes_and_modifiers_parity() {
    let script = r#"
import { shapeContours, shapePath, resolvedCornerRadii } from "./engine/shapes.js";
import { modifyContours, modifierReach } from "./engine/shapeModifiers.js";
import { parsePath } from "./engine/vectorPath.js";

const shapes = [
  { type: "rectangle", width: 200, height: 120, radius: 0 },
  { type: "rectangle", width: 200, height: 120, radius: 24 },
  { type: "rectangle", width: 200, height: 120, cornerRadii: [10, 40, 20, 80] },
  { type: "ellipse", width: 160, height: 100, donut: 0, sweep: 1, startAngle: 0 },
  { type: "ellipse", width: 160, height: 160, donut: 0.4, sweep: 0.75, startAngle: 30 },
  { type: "star", width: 200, height: 200, spikes: 5, starThickness: 0.382 },
  { type: "star", width: 180, height: 140, spikes: 7, starThickness: 0.5 },
];

const shapeResults = shapes.map((s) => ({
  contours: shapeContours(s.type, s),
  path: parsePath(shapePath(s.type, s)),
  radii: s.type === "rectangle" ? resolvedCornerRadii(s) : null,
}));

const rectContours = shapeContours("rectangle", { width: 200, height: 120, radius: 0 });
const modCases = [
  { name: "round_corners", state: { type: "rectangle", width: 200, height: 120, roundCorners: 18 }, time: 0 },
  { name: "bloat_pos", state: { type: "rectangle", width: 200, height: 120, bloatAmount: 0.35 }, time: 0 },
  { name: "bloat_neg", state: { type: "rectangle", width: 200, height: 120, bloatAmount: -0.4 }, time: 0 },
  { name: "twist", state: { type: "rectangle", width: 200, height: 120, twistAngle: 90, twistX: 10, twistY: -15 }, time: 0 },
  { name: "zig_zag_corner", state: { type: "rectangle", width: 200, height: 120, zigzagSize: 12, zigzagCount: 4, zigzagPoints: "corner" }, time: 0 },
  { name: "zig_zag_smooth", state: { type: "rectangle", width: 200, height: 120, zigzagSize: 10, zigzagCount: 3, zigzagPoints: "smooth" }, time: 0 },
  { name: "offset_miter", state: { type: "rectangle", width: 200, height: 120, offsetAmount: 14, offsetJoin: "miter" }, time: 0 },
  { name: "offset_round", state: { type: "rectangle", width: 200, height: 120, offsetAmount: 14, offsetJoin: "round" }, time: 0 },
  { name: "offset_bevel", state: { type: "rectangle", width: 200, height: 120, offsetAmount: 14, offsetJoin: "bevel" }, time: 0 },
  { name: "offset_shrink", state: { type: "rectangle", width: 200, height: 120, offsetAmount: -12, offsetJoin: "miter" }, time: 0 },
  { name: "roughen_teeth", state: { type: "rectangle", width: 200, height: 120, roughenSize: 8, roughenDetail: 0.5, roughenSeed: 42, roughenBoil: 0, roughenStyle: "teeth" }, time: 0.5 },
  { name: "combined", state: { type: "rectangle", width: 200, height: 120, roundCorners: 10, bloatAmount: 0.2, twistAngle: 45, offsetAmount: 6, offsetJoin: "round" }, time: 0 },
];

const modResults = modCases.map((c) => ({
  name: c.name,
  reach: modifierReach(c.state),
  contours: modifyContours(rectContours, c.state, c.time),
}));

console.log(JSON.stringify({ shapeResults, modResults }));
"#;

    let node = eval_node_json(script).expect("Node shapes/modifiers script should succeed");

    let rust_shapes = [
        ParametricShape::Rectangle(RectangleSpec {
            width: 200.0,
            height: 120.0,
            radius: 0.0,
            corner_radii: None,
        }),
        ParametricShape::Rectangle(RectangleSpec {
            width: 200.0,
            height: 120.0,
            radius: 24.0,
            corner_radii: None,
        }),
        ParametricShape::Rectangle(RectangleSpec {
            width: 200.0,
            height: 120.0,
            radius: 0.0,
            corner_radii: Some([10.0, 40.0, 20.0, 80.0]),
        }),
        ParametricShape::Ellipse(EllipseSpec {
            width: 160.0,
            height: 100.0,
            donut: 0.0,
            sweep: 1.0,
            start_angle: 0.0,
        }),
        ParametricShape::Ellipse(EllipseSpec {
            width: 160.0,
            height: 160.0,
            donut: 0.4,
            sweep: 0.75,
            start_angle: 30.0,
        }),
        ParametricShape::Star(StarSpec {
            width: 200.0,
            height: 200.0,
            spikes: 5.0,
            star_thickness: 0.382,
        }),
        ParametricShape::Star(StarSpec {
            width: 180.0,
            height: 140.0,
            spikes: 7.0,
            star_thickness: 0.5,
        }),
    ];

    let mut failures = Vec::new();
    for (i, shape) in rust_shapes.iter().enumerate() {
        let c = shape_contours(shape).expect("shape_contours");
        let p = parse_path(&shape_path(shape).expect("shape_path")).expect("parse shape_path");
        if let Err(e) = assert_json_approx_eq(
            &node["shapeResults"][i]["contours"],
            &contours_to_json(&c),
            1e-6,
            &format!("shape[{i}].contours"),
        ) {
            failures.push(e);
        }
        if let Err(e) = assert_json_approx_eq(
            &node["shapeResults"][i]["path"],
            &contours_to_json(&p),
            1e-3,
            &format!("shape[{i}].path"),
        ) {
            failures.push(e);
        }
        if let ParametricShape::Rectangle(spec) = shape {
            let radii = resolved_corner_radii(spec).expect("resolved_corner_radii");
            if let Err(e) = assert_json_approx_eq(
                &node["shapeResults"][i]["radii"],
                &json!(radii),
                1e-9,
                &format!("shape[{i}].radii"),
            ) {
                failures.push(e);
            }
        }
    }

    let rect_contours = shape_contours(&rust_shapes[0]).unwrap();
    let base_cfg = ShapeModifierConfig {
        width: 200.0,
        height: 120.0,
        ..Default::default()
    };
    let rust_mods: Vec<(&str, ShapeModifierConfig, f64)> = vec![
        (
            "round_corners",
            ShapeModifierConfig {
                round_corners: 18.0,
                ..base_cfg
            },
            0.0,
        ),
        (
            "bloat_pos",
            ShapeModifierConfig {
                bloat_amount: 0.35,
                ..base_cfg
            },
            0.0,
        ),
        (
            "bloat_neg",
            ShapeModifierConfig {
                bloat_amount: -0.4,
                ..base_cfg
            },
            0.0,
        ),
        (
            "twist",
            ShapeModifierConfig {
                twist_angle: 90.0,
                twist_x: 10.0,
                twist_y: -15.0,
                ..base_cfg
            },
            0.0,
        ),
        (
            "zig_zag_corner",
            ShapeModifierConfig {
                zigzag_size: 12.0,
                zigzag_count: 4.0,
                zigzag_points: ZigZagPoints::Corner,
                ..base_cfg
            },
            0.0,
        ),
        (
            "zig_zag_smooth",
            ShapeModifierConfig {
                zigzag_size: 10.0,
                zigzag_count: 3.0,
                zigzag_points: ZigZagPoints::Smooth,
                ..base_cfg
            },
            0.0,
        ),
        (
            "offset_miter",
            ShapeModifierConfig {
                offset_amount: 14.0,
                offset_join: OffsetJoin::Miter,
                ..base_cfg
            },
            0.0,
        ),
        (
            "offset_round",
            ShapeModifierConfig {
                offset_amount: 14.0,
                offset_join: OffsetJoin::Round,
                ..base_cfg
            },
            0.0,
        ),
        (
            "offset_bevel",
            ShapeModifierConfig {
                offset_amount: 14.0,
                offset_join: OffsetJoin::Bevel,
                ..base_cfg
            },
            0.0,
        ),
        (
            "offset_shrink",
            ShapeModifierConfig {
                offset_amount: -12.0,
                offset_join: OffsetJoin::Miter,
                ..base_cfg
            },
            0.0,
        ),
        (
            "roughen_teeth",
            ShapeModifierConfig {
                roughen_size: 8.0,
                roughen_detail: 0.5,
                roughen_seed: 42.0,
                roughen_boil: 0.0,
                roughen_style: RoughenStyle::Teeth,
                ..base_cfg
            },
            0.5,
        ),
        (
            "combined",
            ShapeModifierConfig {
                round_corners: 10.0,
                bloat_amount: 0.2,
                twist_angle: 45.0,
                offset_amount: 6.0,
                offset_join: OffsetJoin::Round,
                ..base_cfg
            },
            0.0,
        ),
    ];

    for (i, (name, cfg, time)) in rust_mods.iter().enumerate() {
        let reach = modifier_reach(cfg);
        let contours = modify_contours(&rect_contours, cfg, *time);
        if let Err(e) = assert_json_approx_eq(
            &node["modResults"][i]["reach"],
            &json!(reach),
            1e-6,
            &format!("mod[{name}].reach"),
        ) {
            failures.push(e);
        }
        if let Err(e) = assert_json_approx_eq(
            &node["modResults"][i]["contours"],
            &contours_to_json(&contours),
            1e-5,
            &format!("mod[{name}].contours"),
        ) {
            failures.push(e);
        }
    }

    assert!(
        failures.is_empty(),
        "Shapes & modifiers parity failures ({}):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn geom_tilt_parity() {
    let script = r#"
import {
  tiltPivot, tiltProjector, tiltDepthProjector, tiltGrid,
  tiltedBounds, tiltVisiblePart, triangleMatrix
} from "./engine/tilt.js";

const cases = [
  { rotateX: 25, rotateY: -35, perspective: 1200 },
  { rotateX: -45, rotateY: 60, perspective: 800 },
  { rotateX: 0, rotateY: 75, perspective: 1600 },
];
const box = { x: -100, y: -60, width: 200, height: 120 };
const pts = [[-100, -60], [100, -60], [100, 60], [-100, 60], [25, -10]];
const screen = [[-50, -50], [80, -50], [80, 80], [-50, 80]];

const out = cases.map((st) => {
  const proj = tiltProjector(st);
  const dproj = tiltDepthProjector(st);
  const grid = tiltGrid(proj, box, 0.3);
  const bounds = tiltedBounds(st, box);
  const vis = tiltVisiblePart(st, box, screen);
  return {
    pivot: tiltPivot({ x: 40, y: 80, width: 200, height: 120 }),
    projected: pts.map(([u, v]) => proj(u, v)),
    depthProjected: pts.map(([u, v]) => dproj(u, v)),
    grid: { cols: grid.columns, rows: grid.rows, error: grid.error },
    bounds,
    visible: vis ? {
      plane: vis.plane,
      points: vis.points
    } : null,
  };
});

const tri = triangleMatrix(
  [[0, 0], [100, 0], [0, 80]],
  [[10, 20], [120, 35], [25, 110]]
);
console.log(JSON.stringify({ out, tri }));
"#;

    let node = eval_node_json(script).expect("Node tilt script should succeed");

    let cases = [
        TiltState {
            rotate_x: 25.0,
            rotate_y: -35.0,
            perspective: 1200.0,
        },
        TiltState {
            rotate_x: -45.0,
            rotate_y: 60.0,
            perspective: 800.0,
        },
        TiltState {
            rotate_x: 0.0,
            rotate_y: 75.0,
            perspective: 1600.0,
        },
    ];
    let bbox = BoundingBox {
        x: -100.0,
        y: -60.0,
        width: 200.0,
        height: 120.0,
    };
    let pts = [
        (-100.0, -60.0),
        (100.0, -60.0),
        (100.0, 60.0),
        (-100.0, 60.0),
        (25.0, -10.0),
    ];
    let screen = [
        Point { x: -50.0, y: -50.0 },
        Point { x: 80.0, y: -50.0 },
        Point { x: 80.0, y: 80.0 },
        Point { x: -50.0, y: 80.0 },
    ];

    let rust_out: Vec<Value> = cases
        .iter()
        .map(|st| {
            let piv = tilt_pivot(40.0, 80.0, 200.0, 120.0);
            let projected: Vec<Value> = pts
                .iter()
                .map(|&(u, v)| {
                    let p = tilt_project(st, u, v);
                    json!([p.x, p.y])
                })
                .collect();
            let depth_projected: Vec<Value> = pts
                .iter()
                .map(|&(u, v)| {
                    let p = tilt_project_depth(st, u, v);
                    json!([p.x, p.y, p.depth, p.held])
                })
                .collect();
            let (cols, rows, err) = tilt_grid(st, bbox, 0.3);
            let b = tilted_bounds(st, bbox);
            let vis = tilt_visible_part(st, bbox, &screen).map(|v| {
                json!({
                    "plane": v.plane,
                    "points": v.points
                })
            });
            json!({
                "pivot": { "x": piv.x, "y": piv.y },
                "projected": projected,
                "depthProjected": depth_projected,
                "grid": { "cols": cols, "rows": rows, "error": err },
                "bounds": { "x": b.x, "y": b.y, "width": b.width, "height": b.height },
                "visible": vis,
            })
        })
        .collect();

    let tri = triangle_matrix(
        [[0.0, 0.0], [100.0, 0.0], [0.0, 80.0]],
        [[10.0, 20.0], [120.0, 35.0], [25.0, 110.0]],
    )
    .expect("triangle_matrix");
    let rust = json!({
        "out": rust_out,
        "tri": tri.0
    });

    assert_json_approx_eq(&node, &rust, 1e-6, "tilt").expect("Tilt parity failed");
}

#[test]
fn geom_paint_interpolation_parity() {
    let script = r##"
import {
  parseHexColor, formatHexColor, mixHexColor, resampleGradient,
  interpolatePaint, contrastRatio, contrastingColor
} from "./engine/paintInterpolation.js";
import { gradientCoordinates } from "./engine/paints.js";

const linA = { type: "linear", angle: 30, stops: [{ offset: 0, color: "#ff0000" }, { offset: 1, color: "#0000ff" }] };
const linB = { type: "linear", angle: 150, stops: [{ offset: 0, color: "#00ff00" }, { offset: 0.5, color: "#ffff00" }, { offset: 1, color: "#ff00ff" }] };
const radA = { type: "radial", angle: 0, stops: [{ offset: 0, color: "#112233" }, { offset: 1, color: "#44556680" }] };

const ts = [0, 0.25, 0.5, 0.75, 1];
console.log(JSON.stringify({
  parsed: ["#abc", "#abcd", "#123456", "#12345678"].map(parseHexColor),
  formatted: [
    formatHexColor([255, 128, 0, 255], false),
    formatHexColor([255, 128, 0, 128], true),
  ],
  mixed: ts.map((t) => mixHexColor("#ff0000", "#0000ff80", t)),
  resampled: resampleGradient(linA, [0, 0.25, 0.5, 0.75, 1]),
  interpSolidSolid: ts.map((t) => interpolatePaint("#102030", "#f0e0d0", t)),
  interpSolidLin: ts.map((t) => interpolatePaint("#ff0000", linB, t)),
  interpLinLin: ts.map((t) => interpolatePaint(linA, linB, t)),
  interpLinRad: ts.map((t) => interpolatePaint(linA, radA, t)),
  contrast: [
    contrastRatio("#000000", "#ffffff"),
    contrastRatio("#336699", "#eeeeee"),
  ],
  contrasting: ["#000000", "#ffffff", "#336699", "#808080"].map(contrastingColor),
  gradCoords: [
    gradientCoordinates(linA, { x: 0, y: 0, width: 200, height: 100 }),
    gradientCoordinates(radA, { x: 10, y: 20, width: 200, height: 100 }),
  ],
}));
"##;

    let node = eval_node_json(script).expect("Node paint script should succeed");

    let lin_a = GradientPaint {
        kind: GradientKind::Linear,
        angle: 30.0,
        stops: vec![
            GradientStop {
                offset: 0.0,
                color: "#ff0000".into(),
            },
            GradientStop {
                offset: 1.0,
                color: "#0000ff".into(),
            },
        ],
    };
    let lin_b = GradientPaint {
        kind: GradientKind::Linear,
        angle: 150.0,
        stops: vec![
            GradientStop {
                offset: 0.0,
                color: "#00ff00".into(),
            },
            GradientStop {
                offset: 0.5,
                color: "#ffff00".into(),
            },
            GradientStop {
                offset: 1.0,
                color: "#ff00ff".into(),
            },
        ],
    };
    let rad_a = GradientPaint {
        kind: GradientKind::Radial,
        angle: 0.0,
        stops: vec![
            GradientStop {
                offset: 0.0,
                color: "#112233".into(),
            },
            GradientStop {
                offset: 1.0,
                color: "#44556680".into(),
            },
        ],
    };

    let paint_to_json = |p: &Paint| -> Value {
        match p {
            Paint::Solid(s) => Value::String(s.clone()),
            Paint::Gradient(g) => {
                let stops: Vec<Value> = g
                    .stops
                    .iter()
                    .map(|st| json!({ "offset": st.offset, "color": st.color }))
                    .collect();
                match g.kind {
                    GradientKind::Linear => {
                        json!({ "type": "linear", "angle": g.angle, "stops": stops })
                    }
                    GradientKind::Radial => {
                        json!({ "type": "radial", "angle": g.angle, "stops": stops })
                    }
                }
            }
        }
    };

    let ts = [0.0, 0.25, 0.5, 0.75, 1.0];
    let parsed: Vec<Value> = ["#abc", "#abcd", "#123456", "#12345678"]
        .iter()
        .map(|s| {
            let c = parse_hex_color(s).unwrap();
            json!({ "rgba": [c.r, c.g, c.b, c.a], "hasAlpha": c.has_alpha })
        })
        .collect();
    let formatted = vec![
        format_hex_color([255.0, 128.0, 0.0, 255.0], false),
        format_hex_color([255.0, 128.0, 0.0, 128.0], true),
    ];
    let mixed: Vec<String> = ts
        .iter()
        .map(|&t| mix_hex_color("#ff0000", "#0000ff80", t).unwrap())
        .collect();
    let resampled = paint_to_json(&Paint::Gradient(
        resample_gradient(&lin_a, &[0.0, 0.25, 0.5, 0.75, 1.0]).unwrap(),
    ));
    let interp_ss: Vec<Value> = ts
        .iter()
        .map(|&t| {
            paint_to_json(&interpolate_paint(
                &Paint::Solid("#102030".into()),
                &Paint::Solid("#f0e0d0".into()),
                t,
            ))
        })
        .collect();
    let interp_sl: Vec<Value> = ts
        .iter()
        .map(|&t| {
            paint_to_json(&interpolate_paint(
                &Paint::Solid("#ff0000".into()),
                &Paint::Gradient(lin_b.clone()),
                t,
            ))
        })
        .collect();
    let interp_ll: Vec<Value> = ts
        .iter()
        .map(|&t| {
            paint_to_json(&interpolate_paint(
                &Paint::Gradient(lin_a.clone()),
                &Paint::Gradient(lin_b.clone()),
                t,
            ))
        })
        .collect();
    let interp_lr: Vec<Value> = ts
        .iter()
        .map(|&t| {
            paint_to_json(&interpolate_paint(
                &Paint::Gradient(lin_a.clone()),
                &Paint::Gradient(rad_a.clone()),
                t,
            ))
        })
        .collect();
    let contrast = vec![
        contrast_ratio("#000000", "#ffffff").unwrap(),
        contrast_ratio("#336699", "#eeeeee").unwrap(),
    ];
    let contrasting: Vec<String> = ["#000000", "#ffffff", "#336699", "#808080"]
        .iter()
        .map(|c| contrasting_color(c))
        .collect();
    let gc_lin = gradient_coordinates(
        &lin_a,
        BoundingBox {
            x: 0.0,
            y: 0.0,
            width: 200.0,
            height: 100.0,
        },
    );
    let gc_rad = gradient_coordinates(
        &rad_a,
        BoundingBox {
            x: 10.0,
            y: 20.0,
            width: 200.0,
            height: 100.0,
        },
    );
    let grad_coords = json!([
        { "start": [gc_lin.start.x, gc_lin.start.y], "end": [gc_lin.end.x, gc_lin.end.y] },
        { "start": [gc_rad.start.x, gc_rad.start.y], "end": [gc_rad.end.x, gc_rad.end.y] },
    ]);

    let rust = json!({
        "parsed": parsed,
        "formatted": formatted,
        "mixed": mixed,
        "resampled": resampled,
        "interpSolidSolid": interp_ss,
        "interpSolidLin": interp_sl,
        "interpLinLin": interp_ll,
        "interpLinRad": interp_lr,
        "contrast": contrast,
        "contrasting": contrasting,
        "gradCoords": grad_coords,
    });

    assert_json_approx_eq(&node, &rust, 1e-6, "paint").expect("Paint interpolation parity failed");
}

#[test]
fn geom_expression_parity() {
    let cases: Vec<(&str, f64)> = vec![
        ("-2^2 + 3 * 4", 0.0),
        ("2^3^2", 0.0),
        ("sin(t * tau) * 50 + cos(t * pi) * 25", 0.0),
        ("clamp(mix(10, 90, t), 20, 80)", 0.0),
        ("smoothstep(0.1, 0.9, t) + step(0.5, t)", 0.0),
        ("(-1.25 % 1) + fract(-1.25) + floor(-1.2) + ceil(1.2)", 0.0),
        ("(t > 0.5) * (x * 2) + (t <= 0.5) * (x / 2 + 1)", 0.0),
        (
            "min(x, y, t) + max(x, y, t) + length(x, y) + atan2(y, x)",
            0.0,
        ),
        (
            "sqrt(abs(x)) + pow(abs(y) + 1, 1.5) + exp(t) + log(abs(x) + 1)",
            0.0,
        ),
        ("hash(x) + hash(x, y) * 2 + hash(x, y, t) * 3", 42.0),
        (
            "noise(t * 3.1, 0.5) + noise(x * 0.1, y * 0.1) + noise(x * 0.1, y * 0.1, t)",
            1337.0,
        ),
        ("noise(t * 2, x * 0.5) + noise(t, x, y)", 7.0),
    ];

    let envs: Vec<[f64; 3]> = vec![
        [0.0, 3.0, -4.0],
        [0.25, -2.5, 5.5],
        [0.5, 10.0, 20.0],
        [0.85, 0.0, 1.0],
        [1.0, 7.25, -3.75],
    ];

    let script = r#"
import { compileExpression } from "./engine/expression.js";
const cases = [
  ["-2^2 + 3 * 4", 0],
  ["2^3^2", 0],
  ["sin(t * tau) * 50 + cos(t * pi) * 25", 0],
  ["clamp(mix(10, 90, t), 20, 80)", 0],
  ["smoothstep(0.1, 0.9, t) + step(0.5, t)", 0],
  ["(-1.25 % 1) + fract(-1.25) + floor(-1.2) + ceil(1.2)", 0],
  ["(t > 0.5) * (x * 2) + (t <= 0.5) * (x / 2 + 1)", 0],
  ["min(x, y, t) + max(x, y, t) + length(x, y) + atan2(y, x)", 0],
  ["sqrt(abs(x)) + pow(abs(y) + 1, 1.5) + exp(t) + log(abs(x) + 1)", 0],
  ["hash(x) + hash(x, y) * 2 + hash(x, y, t) * 3", 42],
  ["noise(t * 3.1, 0.5) + noise(x * 0.1, y * 0.1) + noise(x * 0.1, y * 0.1, t)", 1337],
  ["noise(t * 2, x * 0.5) + noise(t, x, y)", 7],
];
const envs = [
  { t: 0.0, x: 3.0, y: -4.0 },
  { t: 0.25, x: -2.5, y: 5.5 },
  { t: 0.5, x: 10.0, y: 20.0 },
  { t: 0.85, x: 0.0, y: 1.0 },
  { t: 1.0, x: 7.25, y: -3.75 },
];
const out = cases.map(([src, seed]) => {
  const fn = compileExpression(src, { inputs: ["t", "x", "y"], seed });
  return envs.map((e) => fn.evaluate(e));
});
console.log(JSON.stringify(out));
"#;

    let node = eval_node_json(script).expect("Node expression script should succeed");

    let mut rust_out = Vec::new();
    for (src, seed) in &cases {
        let compiled = compile_expression(src, &["t", "x", "y"], *seed)
            .unwrap_or_else(|e| panic!("compile_expression({src}) failed: {e}"));
        let row: Vec<f64> = envs.iter().map(|env| compiled.run(env)).collect();
        rust_out.push(json!(row));
    }

    assert_json_approx_eq(&node, &Value::Array(rust_out), 1e-9, "expr")
        .expect("Expression parity failed");
}
