//! Comprehensive test suite for `kino-ops`: all `ENGINE_OPERATION_TYPES` and every editing
//! module (grouping, masking, reparent, transform, components, clipboard, bulk/CSV, merge, SVG).

use std::collections::{BTreeMap, HashSet};

use kino_geom::{Affine2D, Point};
use kino_schema::{
    Animation, Board, Cue, CueKind, Document, EasingSpec, FrameRate, Layer, LayerMove, LayerType,
    Paint, Rhythm, SceneMove, TextResize, TimedAnimation, VideoType, create_document,
    create_layer_with_id, create_scene_with_id,
};
use kino_text::{FontRegistrationMetadata, FontRegistry, FontStyle as KtFontStyle};
use serde_json::{Value, json};

use crate::*;

const INTER_400: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/fonts/Inter-400.ttf"
);

fn test_fonts() -> FontRegistry {
    let mut reg = FontRegistry::new();
    reg.register_file(
        INTER_400,
        FontRegistrationMetadata {
            family: Some("Inter".to_string()),
            weight: Some(400.0),
            style: Some(KtFontStyle::Normal),
            ..Default::default()
        },
    )
    .expect("load Inter-400.ttf");
    reg
}

fn doc_with_scene(scene_id: &str) -> Document {
    let mut doc = create_document();
    doc.scenes[0].id = scene_id.to_string();
    doc.scenes[0].width = 1280.0;
    doc.scenes[0].height = 720.0;
    doc.scenes[0].duration = 5.0;
    doc
}

fn rect_layer(id: &str, name: &str, x: f64, y: f64, w: f64, h: f64) -> Layer {
    let mut l = create_layer_with_id(LayerType::Rectangle, id);
    l.name = name.to_string();
    l.x = x;
    l.y = y;
    l.width = w;
    l.height = h;
    l
}

// ---------------------------------------------------------------------------
// 1. Catalog & Document ops (7)
// ---------------------------------------------------------------------------

#[test]
fn all_engine_operation_types_are_registered_and_unique() {
    assert_eq!(ENGINE_OPERATION_TYPES.len(), 57);
    let unique: HashSet<&str> = ENGINE_OPERATION_TYPES.iter().copied().collect();
    assert_eq!(unique.len(), 57);
    assert_eq!(AUDIO_CAPTION_OPERATIONS.len(), 12);
    assert_eq!(ANIMATION_GROUP_OP_TYPES.len(), 4);
}

#[test]
fn document_ops_rename_update_waivers_color_filter_add_scene() {
    let mut doc = doc_with_scene("s1");
    let mut img = create_layer_with_id(LayerType::Image, "img1");
    img.name = "Hero".to_string();
    img.src = "/api/media/11111111-1111-1111-1111-111111111111.png".to_string();
    doc.scenes[0].layers.push(img);

    let ctx = OperationContext::default();
    let res = apply_operations(
        &doc,
        &[
            json!({ "type": "rename_project", "name": "Launch Cut" }),
            json!({
                "type": "update_project",
                "properties": {
                    "videoType": "promo",
                    "rhythm": { "bpm": 128.0, "offset": 0.25 },
                    "fps": 24,
                    "shutterAngle": 180.0
                }
            }),
            json!({
                "type": "waive_check",
                "code": "reading_time",
                "target": "img1",
                "reason": "Brief visual flash",
                "detail": "shot-1"
            }),
            json!({
                "type": "color_filter",
                "sceneId": "s1",
                "layerId": "img1",
                "filter": "warm",
                "strength": 0.5
            }),
            json!({
                "type": "add_scene",
                "properties": { "id": "s2", "name": "End Card", "duration": 3.0 }
            }),
        ],
        &ctx,
    )
    .expect("document ops");

    let d = &res.document;
    assert_eq!(d.name, "Launch Cut");
    assert_eq!(d.video_type, Some(VideoType::Promo));
    assert_eq!(d.rhythm.as_ref().unwrap().bpm, 128.0);
    assert_eq!(d.fps.unwrap().as_f64(), 24.0);
    assert_eq!(d.shutter_angle, Some(180.0));
    assert_eq!(d.check_waivers.as_ref().unwrap().len(), 1);
    assert_eq!(d.scenes.len(), 2);
    assert!(d.scenes[1].canvas_x.unwrap() > d.scenes[0].width);
    // color_filter "warm" adds 2 named effects ("Filter warm", "Filter warm 2").
    assert_eq!(d.scenes[0].layers[0].animations.len(), 2);
    assert!(
        d.scenes[0].layers[0].animations[0]
            .name()
            .starts_with("Filter warm")
    );

    // Replacing with "none" clears filter effects; deleting target layer lapses waiver.
    let res2 = apply_operations(
        d,
        &[
            json!({ "type": "color_filter", "sceneId": "s1", "layerId": "img1", "filter": "none" }),
            json!({ "type": "delete_layer", "sceneId": "s1", "layerId": "img1" }),
        ],
        &ctx,
    )
    .expect("clear filter and delete layer");
    assert!(res2.document.scenes[0].layers.is_empty());
    assert!(res2.document.check_waivers.is_none());

    // Explicit unwaive_check removes waiver.
    let res3 = apply_operations(
        d,
        &[json!({ "type": "unwaive_check", "code": "reading_time", "target": "img1" })],
        &ctx,
    )
    .expect("unwaive");
    assert!(res3.document.check_waivers.is_none());
}

// ---------------------------------------------------------------------------
// 2. Grouping, Ungrouping, Reparenting, Group Resize, Layer Order & Flags
// ---------------------------------------------------------------------------

#[test]
fn group_ungroup_reparent_roundtrip_preserves_world_coords_and_animated_keys() {
    let mut doc = doc_with_scene("s1");
    let mut r1 = rect_layer("r1", "Box A", 100.0, 200.0, 80.0, 60.0);
    // Add a position animation on r1.
    let mut from = BTreeMap::new();
    from.insert("x".to_string(), json!(50.0));
    from.insert("y".to_string(), json!(150.0));
    let mut to = BTreeMap::new();
    to.insert("x".to_string(), json!(100.0));
    to.insert("y".to_string(), json!(200.0));
    r1.animations.push(Animation::Custom(TimedAnimation {
        id: "anim-move".to_string(),
        name: "Move".to_string(),
        start: 0.0,
        duration: 1.0,
        easing: EasingSpec::Named("smooth".to_string()),
        intensity: None,
        from,
        to,
        unit: None,
        stagger: None,
        delays: None,
        order: None,
        order_seed: None,
        scatter: None,
        range: None,
        smoothing: None,
        smoothing_intensity: None,
        text_anchor: None,
        text_clip: None,
        anchor: None,
        motion_path: None,
        enabled: None,
        shadow_channels: None,
        from_current: None,
        preset: None,
        discrete: None,
        keys: None,
        behavior: None,
        fill: None,
        extra: BTreeMap::new(),
    }));
    let r2 = rect_layer("r2", "Box B", 300.0, 240.0, 100.0, 80.0);
    doc.scenes[0].layers = vec![r1, r2];

    let ctx = OperationContext::default();
    let grouped = apply_operations(
        &doc,
        &[json!({
            "type": "group_layers",
            "sceneId": "s1",
            "layerIds": ["r1", "r2"],
            "name": "Pair",
            "groupId": "grp1"
        })],
        &ctx,
    )
    .expect("group_layers");

    let s = &grouped.document.scenes[0];
    let g = s.layers.iter().find(|l| l.id == "grp1").unwrap();
    assert_eq!(g.x, 100.0);
    assert_eq!(g.y, 200.0);
    assert_eq!(g.width, 300.0);
    assert_eq!(g.height, 120.0);

    let r1_in = s.layers.iter().find(|l| l.id == "r1").unwrap();
    assert_eq!(r1_in.parent_id.as_deref(), Some("grp1"));
    assert_eq!(r1_in.x, 0.0);
    assert_eq!(r1_in.y, 0.0);
    if let Animation::Custom(t) = &r1_in.animations[0] {
        assert_eq!(t.from["x"].as_f64().unwrap(), -50.0);
        assert_eq!(t.from["y"].as_f64().unwrap(), -50.0);
        assert_eq!(t.to["x"].as_f64().unwrap(), 0.0);
        assert_eq!(t.to["y"].as_f64().unwrap(), 0.0);
    } else {
        panic!("expected custom animation");
    }

    // Rotate the group 90 degrees and move it, then ungroup: world coordinates stay exact!
    let moved_grp = apply_operations(
        &grouped.document,
        &[json!({
            "type": "update_layer",
            "sceneId": "s1",
            "layerId": "grp1",
            "properties": { "x": 200.0, "y": 150.0, "rotation": 90.0 }
        })],
        &ctx,
    )
    .expect("move+rotate group");

    let before_world_r1 = world_matrix_of(
        moved_grp.document.scenes[0]
            .layers
            .iter()
            .find(|l| l.id == "r1")
            .unwrap(),
        &moved_grp.document.scenes[0].layers,
    );

    let ungrouped = apply_operations(
        &moved_grp.document,
        &[json!({
            "type": "ungroup_layer",
            "sceneId": "s1",
            "layerId": "grp1"
        })],
        &ctx,
    )
    .expect("ungroup_layer");

    let r1_after = ungrouped.document.scenes[0]
        .layers
        .iter()
        .find(|l| l.id == "r1")
        .unwrap();
    assert!(r1_after.parent_id.is_none());
    assert!((r1_after.rotation - 90.0).abs() < 1e-6);
    let after_world_r1 = world_matrix_of(r1_after, &ungrouped.document.scenes[0].layers);
    for (a, b) in before_world_r1.0.iter().zip(after_world_r1.0.iter()) {
        assert!((a - b).abs() < 1e-4, "matrix mismatch: {a} vs {b}");
    }
}

#[test]
fn group_resize_proportional_and_box_only_plus_layer_order_and_flags() {
    let mut doc = doc_with_scene("s1");
    let mut g = create_layer_with_id(LayerType::Group, "g1");
    g.x = 50.0;
    g.y = 50.0;
    g.width = 200.0;
    g.height = 100.0;
    let mut c1 = rect_layer("c1", "Child 1", 20.0, 10.0, 40.0, 20.0);
    c1.parent_id = Some("g1".to_string());
    let mut c2 = rect_layer("c2", "Child 2", 80.0, 20.0, 40.0, 20.0);
    c2.parent_id = Some("g1".to_string());
    doc.scenes[0].layers = vec![g, c1, c2];

    // Proportional resize (2x width, 2x height) doubles child position & size.
    let prop = resize_group(
        &doc.scenes[0].layers,
        "g1",
        (50.0, 50.0, 400.0, 200.0),
        true,
        &doc.scenes,
        None,
    )
    .expect("proportional resize");
    let c1_prop = prop.iter().find(|l| l.id == "c1").unwrap();
    assert_eq!(c1_prop.x, 40.0);
    assert_eq!(c1_prop.y, 20.0);
    assert_eq!(c1_prop.width, 80.0);
    assert_eq!(c1_prop.height, 40.0);

    // Box-only resize shifting top-left by (+10, +15) shifts child by (-10, -15) so world stays put.
    let box_only = resize_group(
        &doc.scenes[0].layers,
        "g1",
        (60.0, 65.0, 200.0, 100.0),
        false,
        &doc.scenes,
        None,
    )
    .expect("box-only resize");
    let c1_box = box_only.iter().find(|l| l.id == "c1").unwrap();
    assert_eq!(c1_box.x, 10.0);
    assert_eq!(c1_box.y, -5.0);

    // Inherited lock & hide flags via set_layer_flags + reorder_layer + move_layers.
    let ctx = OperationContext::default();
    let res = apply_operations(
        &doc,
        &[
            json!({ "type": "reorder_layer", "sceneId": "s1", "layerId": "c1", "to": "front" }),
            json!({ "type": "set_layer_flags", "sceneId": "s1", "layerIds": ["g1"], "locked": true, "visible": false }),
        ],
        &ctx,
    )
    .expect("reorder and flags");
    let layers = &res.document.scenes[0].layers;
    let c1_pos = layers.iter().position(|l| l.id == "c1").unwrap();
    let c2_pos = layers.iter().position(|l| l.id == "c2").unwrap();
    assert!(c1_pos > c2_pos);
    assert!(is_effectively_locked(layers, "c1"));
    assert!(is_effectively_hidden(layers, "c1"));

    // Move c2 out of g1 to top of scene.
    let moved = apply_operations(
        &doc,
        &[json!({
            "type": "move_layers",
            "sceneId": "s1",
            "layerIds": ["c2"],
            "position": "top",
            "parentId": null
        })],
        &ctx,
    )
    .expect("move_layers");
    let c2_top = moved.document.scenes[0]
        .layers
        .iter()
        .find(|l| l.id == "c2")
        .unwrap();
    assert!(c2_top.parent_id.is_none());
    assert_eq!(c2_top.x, 130.0);
    assert_eq!(c2_top.y, 70.0);
}

// ---------------------------------------------------------------------------
// 3. Masking (`create_mask`, `remove_mask`, mask validation)
// ---------------------------------------------------------------------------

#[test]
fn create_mask_and_remove_mask_roundtrip_and_fallback() {
    let mut doc = doc_with_scene("s1");
    doc.scenes[0].layers = vec![
        rect_layer("m1", "Shape", 40.0, 40.0, 200.0, 200.0),
        rect_layer("p1", "Photo", 20.0, 20.0, 300.0, 300.0),
    ];
    let ctx = OperationContext::default();

    let masked = apply_operations(
        &doc,
        &[json!({
            "type": "create_mask",
            "sceneId": "s1",
            "layerIds": ["m1", "p1"],
            "groupId": "mg1",
            "maskMode": "alpha",
            "maskInvert": true
        })],
        &ctx,
    )
    .expect("create_mask");

    let s = &masked.document.scenes[0];
    let mg = s.layers.iter().find(|l| l.id == "mg1").unwrap();
    assert!(mg.is_mask_group);
    assert_eq!(mg.mask_invert, Some(true));
    let m1 = s.layers.iter().find(|l| l.id == "m1").unwrap();
    assert!(m1.is_mask);
    assert_eq!(mask_of_group(Some(mg), &s.layers).unwrap().id, "m1");

    // Removing mask ungroups cleanly when group has no opacity/animations.
    let unmasked = apply_operations(
        &masked.document,
        &[json!({ "type": "remove_mask", "sceneId": "s1", "layerId": "mg1" })],
        &ctx,
    )
    .expect("remove_mask");
    assert_eq!(unmasked.document.scenes[0].layers.len(), 2);
    assert!(!unmasked.document.scenes[0].layers[0].is_mask);

    // If mask group has opacity < 1, remove_mask keeps the group and turns off mask flags.
    let faded = apply_operations(
        &masked.document,
        &[json!({
            "type": "update_layer",
            "sceneId": "s1",
            "layerId": "mg1",
            "properties": { "opacity": 0.5 }
        })],
        &ctx,
    )
    .expect("fade mask group");
    let res_keep = remove_masks(&faded.document, "s1", &["mg1".to_string()], None).unwrap();
    assert_eq!(res_keep.kept_group_ids, vec!["mg1".to_string()]);
    assert!(!res_keep.notice.is_empty());
    let kept_g = res_keep.layers.iter().find(|l| l.id == "mg1").unwrap();
    assert!(!kept_g.is_mask_group);
    let kept_m = res_keep.layers.iter().find(|l| l.id == "m1").unwrap();
    assert!(!kept_m.is_mask);
}

// ---------------------------------------------------------------------------
// 4. Alignment, Multi-Transform, Multi-Edit & Selection
// ---------------------------------------------------------------------------

#[test]
fn align_layers_multi_transform_selection_and_shared_value() {
    let mut doc = doc_with_scene("s1");
    let r1 = rect_layer("r1", "A", 100.0, 100.0, 100.0, 50.0);
    let mut r2 = rect_layer("r2", "B", 300.0, 200.0, 100.0, 50.0);
    r2.opacity = 0.5;
    doc.scenes[0].layers = vec![r1, r2];

    // shared_value: same width (100), mixed opacity (1.0 vs 0.5).
    let refs: Vec<&Layer> = doc.scenes[0].layers.iter().collect();
    assert_eq!(
        shared_value(&refs, |l| Some(json!(l.width))),
        SharedState::Shared(json!(100.0))
    );
    assert_eq!(
        shared_value(&refs, |l| Some(json!(l.opacity))),
        SharedState::Mixed
    );

    // align_layers: align right aligns r1's right edge (200) to selection right (400) -> x = 300.
    let ctx = OperationContext::default();
    let aligned = apply_operations(
        &doc,
        &[json!({
            "type": "align_layers",
            "sceneId": "s1",
            "layerIds": ["r1", "r2"],
            "align": "right"
        })],
        &ctx,
    )
    .expect("align_layers");
    assert_eq!(aligned.document.scenes[0].layers[0].x, 300.0);
    assert_eq!(aligned.document.scenes[0].layers[1].x, 300.0);

    // update_layers changes opacity on both.
    let multi = apply_operations(
        &aligned.document,
        &[json!({
            "type": "update_layers",
            "sceneId": "s1",
            "layerIds": ["r1", "r2"],
            "properties": { "opacity": 0.75 }
        })],
        &ctx,
    )
    .expect("update_layers");
    assert_eq!(multi.document.scenes[0].layers[0].opacity, 0.75);
    assert_eq!(multi.document.scenes[0].layers[1].opacity, 0.75);

    // nudge_selection, scale_selection, rotate_selection, pick_layer.
    let nudged = nudge_selection(
        &doc.scenes[0].layers,
        &["r1".to_string(), "r2".to_string()],
        10.0,
        -5.0,
    )
    .unwrap();
    assert_eq!(nudged[0], ("r1".to_string(), 110.0, 95.0));

    let rotated = rotate_selection(
        &doc.scenes[0].layers,
        &["r1".to_string()],
        rotation_about(Point::new(150.0, 125.0), 45.0),
        &doc.scenes,
        None,
    )
    .unwrap();
    assert!((rotated[0].rotation - 45.0).abs() < 1e-6);

    let scaled = scale_selection(
        &doc.scenes[0].layers,
        &["r1".to_string()],
        Affine2D::scale(2.0, 2.0),
        &doc.scenes,
        None,
    )
    .unwrap();
    assert!((scaled[0].width - 200.0).abs() < 1e-6);

    // Group-first picking vs deep picking.
    let grouped = group_layers(
        &doc,
        "s1",
        &["r1".to_string(), "r2".to_string()],
        Some("G"),
        Some("g1"),
        None,
    )
    .unwrap();
    assert_eq!(
        pick_layer(&grouped.layers, &["r1".to_string()], &[], false).as_deref(),
        Some("g1")
    );
    assert_eq!(
        pick_layer(&grouped.layers, &["r1".to_string()], &[], true).as_deref(),
        Some("r1")
    );
    assert_eq!(
        pick_layer(
            &grouped.layers,
            &["r1".to_string()],
            &["r2".to_string()],
            false
        )
        .as_deref(),
        Some("r1")
    );
}

// ---------------------------------------------------------------------------
// 5. Components, Overrides, Detach, Duplicate Scene, Split Layer & Replace Media
// ---------------------------------------------------------------------------

#[test]
fn duplicate_vary_values_step_numbers_and_colors() {
    let numbers = vary_values("scaleX", &json!([0.4, 1.6]), 3).expect("numbers");
    assert_eq!(numbers, vec![json!(0.4), json!(1), json!(1.6)]);
    let colors = vary_values("fill", &json!(["#000000", "#ff0000"]), 3).expect("colors");
    assert_eq!(
        colors,
        vec![json!("#000000"), json!("#800000"), json!("#ff0000")]
    );
    let each = vary_values("text", &json!(["a", "b", "c"]), 3).expect("one per place");
    assert_eq!(each, vec![json!("a"), json!("b"), json!("c")]);
    assert!(vary_values("x", &json!([1, 2, 3]), 4).is_err());
}

#[test]
fn component_extract_overrides_reset_detach_and_duplicate_scene() {
    let mut doc = doc_with_scene("s1");
    let mut txt = create_layer_with_id(LayerType::Text, "t1");
    txt.name = "Title".to_string();
    txt.text = "Hello".to_string();
    txt.x = 120.0;
    txt.y = 80.0;
    doc.scenes[0].layers = vec![txt];

    let ctx = OperationContext::default();
    let extracted = apply_operations(
        &doc,
        &[json!({
            "type": "create_component_from_layers",
            "sceneId": "s1",
            "layerIds": ["t1"],
            "name": "TitleCard",
            "componentSceneId": "comp1",
            "instanceId": "inst1"
        })],
        &ctx,
    )
    .expect("create_component_from_layers");

    assert_eq!(extracted.document.scenes.len(), 2);
    assert!(extracted.document.scenes[1].is_component);
    assert_eq!(extracted.document.scenes[0].layers[0].id, "inst1");

    // Set & reset overrides, insert second instance, duplicate scene, detach first instance.
    let ops_res = apply_operations(
        &extracted.document,
        &[
            json!({
                "type": "set_component_overrides",
                "sceneId": "s1",
                "layerId": "inst1",
                "overrides": { "t1": { "text": "Custom Title" } }
            }),
            json!({
                "type": "insert_component",
                "sceneId": "s1",
                "componentSceneId": "comp1",
                "properties": { "id": "inst2", "x": 400.0, "y": 200.0 }
            }),
            json!({
                "type": "duplicate_scene",
                "sceneId": "comp1"
            }),
        ],
        &ctx,
    )
    .expect("overrides + insert + duplicate_scene");

    let inst1 = ops_res.document.scenes[0]
        .layers
        .iter()
        .find(|l| l.id == "inst1")
        .unwrap();
    assert_eq!(
        inst1.component_overrides.as_ref().unwrap()["t1"]["text"],
        json!("Custom Title")
    );
    // Duplicating a main component scene creates a scene holding a linked instance.
    assert_eq!(ops_res.document.scenes.len(), 3);
    assert_eq!(
        ops_res.document.scenes[2].layers[0].layer_type,
        LayerType::Component
    );

    // Reset override, then detach inst1.
    let detached = apply_operations(
        &ops_res.document,
        &[
            json!({
                "type": "reset_component_overrides",
                "sceneId": "s1",
                "layerId": "inst1",
                "componentPaths": ["t1"]
            }),
            json!({
                "type": "detach_component",
                "sceneId": "s1",
                "layerId": "inst1"
            }),
        ],
        &ctx,
    )
    .expect("reset + detach");
    let detached_layers = &detached.document.scenes[0].layers;
    assert!(
        detached_layers
            .iter()
            .any(|l| l.layer_type == LayerType::Group)
    );
    assert!(
        detached_layers
            .iter()
            .any(|l| l.layer_type == LayerType::Text)
    );
}

#[test]
fn split_layer_and_replace_media_and_frame_shot() {
    let mut doc = doc_with_scene("s1");
    let mut vid = create_layer_with_id(LayerType::Video, "v1");
    vid.name = "Clip".to_string();
    vid.src = "/api/media/aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa.mp4".to_string();
    vid.media_start = 0.0;
    vid.media_duration = 4.0;
    vid.media_source_duration = 10.0;
    doc.scenes[0].layers = vec![vid];

    // Split at 1.5s, skipping to 2.5s.
    let split = split_layer(&doc, "s1", "v1", 1.5, Some(2.5), Some("v2"), Some("Clip B"))
        .expect("split_layer");
    let l1 = split.document.scenes[0]
        .layers
        .iter()
        .find(|l| l.id == "v1")
        .unwrap();
    let l2 = split.document.scenes[0]
        .layers
        .iter()
        .find(|l| l.id == "v2")
        .unwrap();
    assert_eq!(l1.media_duration, 1.5);
    assert_eq!(l2.media_start, 1.5);
    assert_eq!(l2.media_offset, 2.5);
    assert_eq!(l2.media_duration, 1.5);

    // replace_media + frame_shot (portrait clip in landscape scene -> full-frame focal cover, no blur-fill card).
    let mut ctx = OperationContext::default();
    ctx.media_by_id.insert(
        "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb.mp4".to_string(),
        UploadedMediaRecord {
            id: "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb.mp4".to_string(),
            src: "/api/media/bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb.mp4".to_string(),
            mime: "video/mp4".to_string(),
            name: Some("NewClip.mp4".to_string()),
            duration: Some(8.0),
            animated: None,
            frame_count: None,
            measurement_succeeded: Some(true),
            log: None,
        },
    );
    let framed = apply_operations(
        &doc,
        &[
            json!({
                "type": "replace_media",
                "sceneId": "s1",
                "layerId": "v1",
                "mediaId": "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb.mp4"
            }),
            json!({
                "type": "frame_shot",
                "sceneId": "s1",
                "layerId": "v1",
                "size": { "width": 1080.0, "height": 1920.0 }
            }),
        ],
        &ctx,
    )
    .expect("replace_media + frame_shot");

    let scene = &framed.document.scenes[0];
    assert_eq!(scene.layers.len(), 1);
    let v1 = &scene.layers[0];
    assert_eq!(v1.id, "v1");
    assert_eq!(v1.radius, 0.0);
    assert!(v1.shadow.is_none());
    assert!(v1.width >= scene.width && v1.height >= scene.height);
    assert!(v1.x <= 0.0 && v1.x + v1.width >= scene.width);
    assert!(v1.y <= 0.0 && v1.y + v1.height >= scene.height);
    assert_eq!(
        v1.src,
        "/api/media/bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb.mp4"
    );
}

// ---------------------------------------------------------------------------
// 6. Layer ops: add_layer (poses + status-line), style_text_range, convert_to_shape, outline_text
// ---------------------------------------------------------------------------

#[test]
fn layer_ops_poses_status_line_style_range_convert_shape_and_outline_text() {
    let fonts = test_fonts();
    let mut doc = doc_with_scene("s1");
    let mut badge = rect_layer("badge", "Status", 20.0, 20.0, 120.0, 32.0);
    badge.move_ref = Some(LayerMove {
        name: "status-line".to_string(),
        instance: "m-status".to_string(),
        part: "badge".to_string(),
    });
    doc.scenes[0].layers.push(badge);
    doc.scenes[0].moves = Some(vec![SceneMove {
        id: "m-status".to_string(),
        name: "status-line".to_string(),
        settings: BTreeMap::new(),
        tags: None,
        start: None,
        end: None,
        cues: None,
        restore: None,
        trigger: None,
        extra: BTreeMap::new(),
    }]);

    let ctx = OperationContext {
        fonts: Some(&fonts),
        ..Default::default()
    };

    let res = apply_operations(
        &doc,
        &[
            // Video inserts UNDER status-line badge.
            json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "video",
                "properties": { "id": "vid1", "name": "Footage" }
            }),
            // Path with poses.
            json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "path",
                "properties": {
                    "id": "p1",
                    "name": "Wiggle",
                    "poses": ["M 0 0 L 100 0", "M 0 5 L 100 -5"]
                }
            }),
            // Rectangle converted to shape.
            json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "rectangle",
                "properties": { "id": "rect1", "width": 160.0, "height": 80.0, "radius": 12.0 }
            }),
            json!({
                "type": "convert_to_shape",
                "sceneId": "s1",
                "layerId": "rect1"
            }),
            // Text with auto-fit, range styling, and outline_text.
            json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "text",
                "properties": { "id": "txt1", "name": "Headline", "text": "Hello World" }
            }),
            json!({
                "type": "style_text_range",
                "sceneId": "s1",
                "layerId": "txt1",
                "text": "World",
                "style": { "fill": "#ff3366", "fontSize": 64.0 }
            }),
            json!({
                "type": "outline_text",
                "sceneId": "s1",
                "layerId": "txt1"
            }),
        ],
        &ctx,
    )
    .expect("layer ops");

    let layers = &res.document.scenes[0].layers;
    let vid_pos = layers.iter().position(|l| l.id == "vid1").unwrap();
    let badge_pos = layers.iter().position(|l| l.id == "badge").unwrap();
    assert!(
        vid_pos < badge_pos,
        "video must insert under status-line badge"
    );

    let p1 = layers.iter().find(|l| l.id == "p1").unwrap();
    assert_eq!(p1.animations.len(), 1);
    assert_eq!(p1.animations[0].id(), "p1-poses");

    let rect1 = layers.iter().find(|l| l.id == "rect1").unwrap();
    assert_eq!(rect1.layer_type, LayerType::Path);
    assert_eq!(rect1.converted_from.as_deref(), Some("rectangle"));
    assert!(rect1.path.starts_with('M'));

    let txt1 = layers.iter().find(|l| l.id == "txt1").unwrap();
    assert!(!txt1.visible, "outlined text stays hidden");
    assert!(txt1.text_style_ranges.as_ref().unwrap().len() == 1);
    let outline_grp = layers
        .iter()
        .find(|l| l.layer_type == LayerType::Group && l.name == "Headline outlines")
        .unwrap();
    let letter_paths: Vec<&Layer> = layers
        .iter()
        .filter(|l| l.parent_id.as_deref() == Some(outline_grp.id.as_str()))
        .collect();
    assert_eq!(letter_paths.len(), 10); // "HelloWorld" = 10 non-space glyphs
}

/// Outlines are the letters as drawn, so per-letter `jitter` stays.
#[test]
fn outline_text_keeps_the_jitter_of_the_letters() {
    let fonts = test_fonts();
    let ctx = OperationContext {
        fonts: Some(&fonts),
        ..Default::default()
    };
    let first_letter = |properties: Value| {
        let mut all = json!({ "id": "t", "name": "T", "text": "HHH" });
        (all.as_object_mut().unwrap()).extend(properties.as_object().unwrap().clone());
        let ops = [
            json!({ "type": "add_layer", "sceneId": "s1", "layerType": "text", "properties": all }),
            json!({ "type": "outline_text", "sceneId": "s1", "layerId": "t" }),
        ];
        let made = apply_operations(&doc_with_scene("s1"), &ops, &ctx).expect("outline");
        let layers = &made.document.scenes[0].layers;
        let letter = layers.iter().find(|l| l.layer_type == LayerType::Path);
        letter.expect("a letter").width
    };
    let straight = first_letter(json!({}));
    let turned = first_letter(json!({ "jitter": { "rotation": 40.0, "seed": 3 } }));
    assert!(turned > straight + 1.0, "{turned} against {straight}");
}

// ---------------------------------------------------------------------------
// 7. All Animation Ops + Group Composition + Stagger + Scene Length Follow
// ---------------------------------------------------------------------------

#[test]
fn animation_ops_add_update_delete_compose_ungroup_duplicate_convert_stagger() {
    let mut doc = doc_with_scene("s1");
    doc.scenes[0].layers = vec![
        rect_layer("r1", "Card 1", 100.0, 100.0, 200.0, 120.0),
        rect_layer("r2", "Card 2", 360.0, 100.0, 200.0, 120.0),
    ];
    let ctx = OperationContext::default();

    // Add preset slide-in at t=1.0 (triggers showBeforeEntrance), custom opacity, and effect.
    let added = apply_operations(
        &doc,
        &[
            json!({
                "type": "add_animation",
                "sceneId": "s1",
                "layerId": "r1",
                "id": "a1",
                "preset": "slide-up",
                "start": 1.0
            }),
            json!({
                "type": "add_animation",
                "sceneId": "s1",
                "layerId": "r1",
                "id": "a2",
                "animation": {
                    "kind": "custom",
                    "start": 2.0,
                    "duration": 0.5,
                    "from": { "rotation": 0.0 },
                    "to": { "rotation": 45.0 }
                },
                "anchor": "top-left"
            }),
            json!({
                "type": "add_animation",
                "sceneId": "s1",
                "layerId": "r2",
                "id": "a3",
                "preset": "fade-in",
                "start": 0.5
            }),
        ],
        &ctx,
    )
    .expect("add_animation");

    let r1 = &added.document.scenes[0].layers[0];
    assert_eq!(r1.anchor, Some([0.0, 0.0]));
    // slide-up at t=1.0 has no opacity:0, so showBeforeEntrance adds a Show at 1.0.
    assert!(
        r1.animations
            .iter()
            .any(|a| matches!(a, Animation::Show(v) if (v.start - 1.0).abs() < 1e-6))
    );

    // Rename, update_animation, update_animations, stagger_animations.
    let edited = apply_operations(
        &added.document,
        &[
            json!({ "type": "rename_animation", "sceneId": "s1", "animationId": "a2", "name": "Spin" }),
            json!({ "type": "update_animation", "sceneId": "s1", "layerId": "r1", "animationId": "a1", "properties": { "start": 1.5 } }),
            json!({ "type": "update_animations", "sceneId": "s1", "animationIds": ["a2", "a3"], "properties": { "enabled": false } }),
            json!({ "type": "stagger_animations", "sceneId": "s1", "items": ["a2", "a3"], "delay": 0.25, "order": "timeline" }),
        ],
        &ctx,
    )
    .expect("rename + update + stagger");

    let r1_ed = &edited.document.scenes[0].layers[0];
    assert_eq!(
        r1_ed
            .animations
            .iter()
            .find(|a| a.id() == "a2")
            .unwrap()
            .name(),
        "Spin"
    );
    // Entrance Show followed a1 from 1.0 -> 1.5!
    assert!(
        r1_ed
            .animations
            .iter()
            .any(|a| matches!(a, Animation::Show(v) if (v.start - 1.5).abs() < 1e-6))
    );

    // Group, duplicate, ungroup, and convert_to_actions.
    let grouped = apply_operations(
        &edited.document,
        &[json!({
            "type": "group_animations",
            "sceneId": "s1",
            "animationIds": ["a1", "a2"],
            "name": "Combo"
        })],
        &ctx,
    )
    .expect("group_animations");
    let comp_id = grouped.document.scenes[0].layers[0]
        .animations
        .iter()
        .find(|a| matches!(a, Animation::Composed(_)))
        .unwrap()
        .id()
        .to_string();

    let dup_ungroup = apply_operations(
        &grouped.document,
        &[
            json!({ "type": "duplicate_animations", "sceneId": "s1", "animationIds": [comp_id.clone()] }),
            json!({ "type": "ungroup_animations", "sceneId": "s1", "animationIds": [comp_id] }),
            json!({ "type": "convert_to_actions", "sceneId": "s1", "animationIds": ["a3"] }),
        ],
        &ctx,
    )
    .expect("dup + ungroup + convert_to_actions");
    assert!(matches!(
        dup_ungroup.document.scenes[0].layers[1].animations[0],
        Animation::Composed(_)
    ));

    // Delete animation removes entrance Show via followEntrance.
    let deleted = apply_operations(
        &edited.document,
        &[json!({ "type": "delete_animation", "sceneId": "s1", "layerId": "r1", "animationId": "a1" })],
        &ctx,
    )
    .expect("delete_animation");
    assert!(
        !deleted.document.scenes[0].layers[0]
            .animations
            .iter()
            .any(|a| matches!(a, Animation::Show(_)))
    );
}

#[test]
fn update_scene_duration_follows_whole_scene_effects_and_board() {
    let mut doc = doc_with_scene("s1");
    doc.board = Some(
        serde_json::from_value::<Board>(json!({
            "rev": 1,
            "music": "none",
            "shots": [
                {
                    "id": "sh1",
                    "cue": 0.0,
                    "dur": 2.5,
                    "pacing": "beat_cut",
                    "media": "none",
                    "in": "none",
                    "crop": "none",
                    "subject": "none",
                    "follow": "none",
                    "text": "none",
                    "sound": "none",
                    "why": "opening beat"
                },
                {
                    "id": "sh2",
                    "cue": 2.5,
                    "dur": 2.5,
                    "pacing": "beat_cut",
                    "media": "none",
                    "in": "none",
                    "crop": "none",
                    "subject": "none",
                    "follow": "none",
                    "text": "none",
                    "sound": "none",
                    "why": "closing beat"
                }
            ]
        }))
        .expect("board"),
    );
    let mut bg_rect = rect_layer("bg", "Plate", 0.0, 0.0, 1280.0, 720.0);
    bg_rect
        .animations
        .push(Animation::Hide(kino_schema::VisibilityAnimation {
            id: "h-end".to_string(),
            name: "Hide".to_string(),
            start: 5.0,
            enabled: None,
            extra: BTreeMap::new(),
        }));
    doc.scenes[0].layers.push(bg_rect);

    let ctx = OperationContext::default();
    let res = apply_operations(
        &doc,
        &[json!({
            "type": "update_scene",
            "sceneId": "s1",
            "properties": { "duration": 5.5, "finish": true, "letterbox": 2.39 }
        })],
        &ctx,
    )
    .expect("update_scene");

    assert_eq!(res.document.scenes[0].duration, 5.5);
    assert!(res.document.scenes[0].finish.is_some());
    assert_eq!(res.document.scenes[0].letterbox, Some(2.39));
    // Board last shot extended from 2.5 -> 3.0 (ending at 5.5) and rev bumped.
    assert_eq!(res.document.board.as_ref().unwrap().rev, 2);
    assert_eq!(res.document.board.as_ref().unwrap().shots[1].dur, 3.0);
    // Full-frame plate Hide followed from 5.0 -> 5.5.
    assert_eq!(res.document.scenes[0].layers[0].animations[0].start(), 5.5);
}

// ---------------------------------------------------------------------------
// 8. CSV Parsing/Writing (Formula Protection) & Bulk Create
// ---------------------------------------------------------------------------

#[test]
fn csv_parser_writer_delimiters_newlines_and_formula_protection() {
    // Semicolon auto-detection + BOM + quoted newline.
    let raw = "\u{FEFF}id;Title\r\nv1;\"Line 1\nLine 2\"\r\nv2;Plain\r\n";
    let parsed = parse_csv(raw, None).expect("parse semicolon CSV");
    assert_eq!(parsed.header, vec!["id", "Title"]);
    assert_eq!(parsed.rows.len(), 2);
    assert_eq!(parsed.rows[0][1], "Line 1\nLine 2");

    // Formula-injection protection round-trip (`=SUM(A1)`, `'=A1`, `+1`, `-2`, `@cmd`).
    let rows = vec![
        vec!["id".to_string(), "Value".to_string()],
        vec!["r1".to_string(), "=SUM(A1:A5)".to_string()],
        vec!["r2".to_string(), "'=ALREADY".to_string()],
        vec!["r3".to_string(), "+123".to_string()],
        vec!["r4".to_string(), "-456".to_string()],
        vec!["r5".to_string(), "@alert".to_string()],
    ];
    let written = write_csv(&rows, true);
    assert!(written.starts_with('\u{FEFF}'));
    assert!(written.contains("'=SUM(A1:A5)"));
    assert!(written.contains("''=ALREADY"));
    let roundtrip = parse_csv(&written, None).expect("roundtrip formula CSV");
    assert_eq!(roundtrip.rows[0][1], "=SUM(A1:A5)");
    assert_eq!(roundtrip.rows[1][1], "'=ALREADY");
    assert_eq!(roundtrip.rows[2][1], "+123");
    assert_eq!(roundtrip.rows[3][1], "-456");
    assert_eq!(roundtrip.rows[4][1], "@alert");
}

#[test]
fn bulk_create_operation_creates_updates_and_deletes_variants() {
    let mut doc = doc_with_scene("base");
    doc.scenes[0].name = "Card".to_string();
    let mut title = create_layer_with_id(LayerType::Text, "title-layer");
    title.name = "Title".to_string();
    title.text = "Default".to_string();
    doc.scenes[0].layers.push(title);

    let ctx = OperationContext::default();
    let created = apply_operations(
        &doc,
        &[json!({
            "type": "bulk_create",
            "sceneId": "base",
            "csv": "id,Title\r\nvar-a,Alpha\r\nvar-b,Beta\r\n"
        })],
        &ctx,
    )
    .expect("bulk_create initial");

    assert!(created.document.scenes[0].is_component);
    assert_eq!(created.document.scenes.len(), 3);
    assert_eq!(created.document.scenes[1].name, "Card - var-a");
    assert_eq!(created.document.scenes[2].name, "Card - var-b");

    // Re-run with var-a updated and var-b omitted + deleteMissing: true.
    let updated = apply_operations(
        &created.document,
        &[json!({
            "type": "bulk_create",
            "sceneId": "base",
            "rows": [["id", "Title"], ["var-a", "Alpha Updated"]],
            "deleteMissing": true
        })],
        &ctx,
    )
    .expect("bulk_create update + deleteMissing");

    assert_eq!(updated.document.scenes.len(), 2);
    let inst = &updated.document.scenes[1].layers[0];
    assert_eq!(
        inst.component_overrides.as_ref().unwrap()["title-layer"]["text"],
        json!("Alpha Updated")
    );
}

// ---------------------------------------------------------------------------
// 9. Clipboard (Layers, Component Closure, Animations Rebasing, Scene, Paste-Replace)
// ---------------------------------------------------------------------------

#[test]
fn clipboard_copy_paste_layers_animations_scene_and_paste_replace() {
    let mut doc = doc_with_scene("s1");
    let mut r1 = rect_layer("r1", "Hero", 100.0, 100.0, 200.0, 100.0);
    r1.fill = Paint::Solid("#ff0000".to_string());
    let mut from = BTreeMap::new();
    from.insert("x".to_string(), json!(60.0));
    from.insert("opacity".to_string(), json!(0.0));
    let mut to = BTreeMap::new();
    to.insert("x".to_string(), json!(100.0));
    to.insert("opacity".to_string(), json!(1.0));
    r1.animations.push(Animation::In(TimedAnimation {
        id: "slide1".to_string(),
        name: "Slide In".to_string(),
        start: 0.5,
        duration: 0.6,
        easing: EasingSpec::Named("smooth".to_string()),
        intensity: None,
        from,
        to,
        unit: None,
        stagger: None,
        delays: None,
        order: None,
        order_seed: None,
        scatter: None,
        range: None,
        smoothing: None,
        smoothing_intensity: None,
        text_anchor: None,
        text_clip: None,
        anchor: None,
        motion_path: None,
        enabled: None,
        shadow_channels: None,
        from_current: None,
        preset: None,
        discrete: None,
        keys: None,
        behavior: None,
        fill: None,
        extra: BTreeMap::new(),
    }));
    let mut r2 = rect_layer("r2", "Other", 400.0, 200.0, 100.0, 100.0);
    r2.opacity = 0.5;
    doc.scenes[0].layers = vec![r1, r2];

    // Copy & paste layers into a new scene.
    let mut s2 = create_scene_with_id("s2");
    s2.name = "Target".to_string();
    doc.scenes.push(s2);

    let layer_env = copy_layers(&doc, "s1", &["r1".to_string()]).expect("copy_layers");
    let pasted_layers = paste_layers(&doc, "s2", &layer_env, None, None).expect("paste_layers");
    assert_eq!(pasted_layers.document.scenes[1].layers.len(), 1);
    assert_ne!(pasted_layers.document.scenes[1].layers[0].id, "r1");

    // Copy & paste animation onto r2: x rebases (+300) and opacity scales (0.5x).
    let anim_env = copy_animation(&doc, "s1", "r1", "slide1").expect("copy_animation");
    let pasted_anim = paste_animations(&doc, "s1", &["r2".to_string()], &anim_env, Some(1.0))
        .expect("paste_animations");
    let r2_after = pasted_anim.document.scenes[0]
        .layers
        .iter()
        .find(|l| l.id == "r2")
        .unwrap();
    assert_eq!(r2_after.animations.len(), 1);
    if let Animation::In(t) = &r2_after.animations[0] {
        assert_eq!(t.start, 1.0);
        assert_eq!(t.from["x"].as_f64().unwrap(), 360.0);
        assert_eq!(t.to["x"].as_f64().unwrap(), 400.0);
        assert_eq!(t.to["opacity"].as_f64().unwrap(), 0.5);
    } else {
        panic!("expected In animation");
    }

    // Scene copy & paste.
    let scene_env = copy_scene(&doc, "s1").expect("copy_scene");
    let (with_scene, new_sid) =
        paste_scene(&doc, None, &scene_env, false, None).expect("paste_scene");
    assert_eq!(with_scene.scenes.len(), 3);
    assert_eq!(
        with_scene
            .scenes
            .iter()
            .find(|s| s.id == new_sid)
            .unwrap()
            .layers
            .len(),
        2
    );

    // Paste-and-replace r2 with r1: preserves r2's id, name, and center.
    let replaced = paste_replace_layers(&doc, "s1", &["r2".to_string()], &layer_env, None)
        .expect("paste_replace_layers");
    let rep_r2 = replaced.document.scenes[0]
        .layers
        .iter()
        .find(|l| l.id == "r2")
        .unwrap();
    assert_eq!(rep_r2.name, "Other");
    assert_eq!(rep_r2.fill, Paint::Solid("#ff0000".to_string()));
    assert_eq!(rep_r2.x + rep_r2.width / 2.0, 450.0);
    assert_eq!(rep_r2.y + rep_r2.height / 2.0, 250.0);
}

// ---------------------------------------------------------------------------
// 10. Three-way Document Merge (`merge_documents`)
// ---------------------------------------------------------------------------

#[test]
fn three_way_merge_clean_and_conflicts() {
    let mut base = doc_with_scene("s1");
    base.name = "Original".to_string();
    base.scenes[0].layers = vec![
        rect_layer("l1", "One", 10.0, 20.0, 100.0, 100.0),
        rect_layer("l2", "Two", 200.0, 20.0, 100.0, 100.0),
    ];

    // Clean merge: ours edits l1.x and adds l3; theirs edits l2.y and renames project.
    let mut ours = base.clone();
    ours.scenes[0].layers[0].x = 50.0;
    ours.scenes[0]
        .layers
        .push(rect_layer("l3", "Three", 400.0, 20.0, 50.0, 50.0));

    let mut theirs = base.clone();
    theirs.name = "Remote Name".to_string();
    theirs.scenes[0].layers[1].y = 80.0;

    let clean = merge_documents(&base, &ours, &theirs).expect("clean merge");
    assert!(clean.conflicts.is_empty());
    assert_eq!(clean.document.name, "Remote Name");
    assert_eq!(clean.document.scenes[0].layers.len(), 3);
    assert_eq!(
        clean.document.scenes[0]
            .layers
            .iter()
            .find(|l| l.id == "l1")
            .unwrap()
            .x,
        50.0
    );
    assert_eq!(
        clean.document.scenes[0]
            .layers
            .iter()
            .find(|l| l.id == "l2")
            .unwrap()
            .y,
        80.0
    );

    // Conflicting property edit + delete-vs-edit conflict.
    let mut ours_c = base.clone();
    ours_c.scenes[0].layers[0].x = 99.0;
    ours_c.scenes[0].layers.retain(|l| l.id != "l2");

    let mut theirs_c = base.clone();
    theirs_c.scenes[0].layers[0].x = 77.0;
    theirs_c.scenes[0].layers[1].y = 123.0;

    let conflicted = merge_documents(&base, &ours_c, &theirs_c).expect("conflict merge");
    assert_eq!(conflicted.conflicts.len(), 2);
    // Ours wins conflicting value (99.0).
    assert_eq!(conflicted.document.scenes[0].layers[0].x, 99.0);
    // Delete wins over concurrent edit of l2.
    assert!(
        conflicted.document.scenes[0]
            .layers
            .iter()
            .all(|l| l.id != "l2")
    );
    assert!(
        conflicted
            .conflicts
            .iter()
            .any(|c| c.resolution == ConflictResolution::Ours)
    );
    assert!(
        conflicted
            .conflicts
            .iter()
            .any(|c| c.resolution == ConflictResolution::Deleted && c.ours_deleted)
    );
}

// ---------------------------------------------------------------------------
// 11. SVG Import -> Normalized Kino Layers (`svg_layers.rs`)
// ---------------------------------------------------------------------------

#[test]
fn svg_import_converts_into_normalized_kino_layers() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="300" viewBox="0 0 400 300">
        <g id="card">
            <rect x="10" y="20" width="120" height="80" rx="8" fill="#3366ff" />
            <circle cx="200" cy="100" r="40" fill="#ff3366" />
            <path d="M 10 200 L 110 200 L 60 260 Z" fill="#00cc88" />
        </g>
    </svg>"##;

    let imported = import_svg_to_layers(svg, &kino_geom::svg_import::SvgImportOptions::default())
        .expect("import SVG");
    assert_eq!(imported.width, 400.0);
    assert_eq!(imported.height, 300.0);
    assert!(
        imported
            .layers
            .iter()
            .any(|l| l.layer_type == LayerType::Group)
    );
    assert!(
        imported
            .layers
            .iter()
            .any(|l| l.layer_type == LayerType::Rectangle && (l.radius - 8.0).abs() < 1e-6)
    );
    assert!(
        imported
            .layers
            .iter()
            .any(|l| l.layer_type == LayerType::Ellipse)
    );
    assert!(
        imported
            .layers
            .iter()
            .any(|l| l.layer_type == LayerType::Path && !l.path.is_empty())
    );

    // Ensure imported layers pass full document schema validation!
    let mut doc = doc_with_scene("svg-scene");
    doc.scenes[0].layers = imported.layers;
    let val = serde_json::to_value(&doc).unwrap();
    let parsed = kino_schema::parse_document_value(val).expect("SVG layers pass schema validation");
    assert_eq!(parsed.scenes[0].layers.len(), doc.scenes[0].layers.len());
}

// ---------------------------------------------------------------------------
// 12. Update Layer: axes merge, script values merge, carryPresets, carryVolume
// ---------------------------------------------------------------------------

#[test]
fn update_layer_merges_axes_script_values_carries_presets_and_volume() {
    let mut doc = doc_with_scene("s1");
    let mut text = create_layer_with_id(LayerType::Text, "t1");
    let mut axes = BTreeMap::new();
    axes.insert("wght".to_string(), 500.0);
    axes.insert("wdth".to_string(), 90.0);
    text.axes = Some(axes);

    let mut script = create_layer_with_id(LayerType::Script, "sc1");
    script.script =
        Some("export default function setup() { return function draw() {}; }".to_string());
    script.inputs = Some(vec![
        json!({ "key": "speed", "type": "number", "min": 0, "max": 10 }),
        json!({ "key": "tint", "type": "color" }),
    ]);
    let mut vals = BTreeMap::new();
    vals.insert("speed".to_string(), json!(2.0));
    vals.insert("tint".to_string(), json!("#ffffff"));
    script.values = Some(vals);

    let mut audio = create_layer_with_id(LayerType::Audio, "au1");
    audio.volume = 1.0;
    let mut vfrom = BTreeMap::new();
    vfrom.insert("volume".to_string(), json!(1.0));
    let mut vto = BTreeMap::new();
    vto.insert("volume".to_string(), json!(0.2));
    audio.animations.push(Animation::Custom(TimedAnimation {
        id: "dip".to_string(),
        name: "Dip".to_string(),
        start: 1.0,
        duration: 0.5,
        easing: EasingSpec::Named("linear".to_string()),
        intensity: None,
        from: vfrom,
        to: vto,
        unit: None,
        stagger: None,
        delays: None,
        order: None,
        order_seed: None,
        scatter: None,
        range: None,
        smoothing: None,
        smoothing_intensity: None,
        text_anchor: None,
        text_clip: None,
        anchor: None,
        motion_path: None,
        enabled: None,
        shadow_channels: None,
        from_current: None,
        preset: None,
        discrete: None,
        keys: None,
        behavior: None,
        fill: None,
        extra: BTreeMap::new(),
    }));

    doc.scenes[0].layers = vec![text, script, audio];

    let ctx = OperationContext::default();
    let res = apply_operations(
        &doc,
        &[
            json!({
                "type": "update_layer",
                "sceneId": "s1",
                "layerId": "t1",
                "properties": { "axes": { "wght": 700.0, "wdth": null } }
            }),
            json!({
                "type": "update_layer",
                "sceneId": "s1",
                "layerId": "sc1",
                "properties": { "values": { "speed": 5.0 } }
            }),
            json!({
                "type": "update_layer",
                "sceneId": "s1",
                "layerId": "au1",
                "properties": { "volume": 0.5 }
            }),
        ],
        &ctx,
    )
    .expect("update_layer merges");

    let t1 = &res.document.scenes[0].layers[0];
    assert_eq!(t1.axes.as_ref().unwrap().get("wght"), Some(&700.0));
    assert!(!t1.axes.as_ref().unwrap().contains_key("wdth"));

    let sc1 = &res.document.scenes[0].layers[1];
    assert_eq!(sc1.values.as_ref().unwrap()["speed"], json!(5.0));
    assert_eq!(sc1.values.as_ref().unwrap()["tint"], json!("#ffffff"));

    let au1 = &res.document.scenes[0].layers[2];
    if let Animation::Custom(t) = &au1.animations[0] {
        assert_eq!(t.from["volume"].as_f64().unwrap(), 0.5);
        assert_eq!(t.to["volume"].as_f64().unwrap(), 0.1);
    } else {
        panic!("expected custom volume animation");
    }
    assert!(!res.reports.is_empty());
}

#[test]
fn selection_transform_drag_and_fields_math() {
    let mut doc = doc_with_scene("s1");
    let mut r1 = rect_layer("r1", "Card", 100.0, 100.0, 200.0, 100.0);
    r1.lock_aspect = true;
    let r2 = rect_layer("r2", "Badge", 350.0, 150.0, 100.0, 50.0);
    doc.scenes[0].layers = vec![r1.clone(), r2];

    let patch = size_field_patch(&r1, "width", 400.0, None, None).expect("sizeFieldPatch");
    assert_eq!(patch.get("width"), Some(&400.0));
    assert_eq!(patch.get("height"), Some(&200.0));

    let fp = fixed_point(1, 1, false, false).expect("fixedPoint");
    assert_eq!(fp, FixedPoint { u: 0.0, v: 0.0 });
    let (w, h) = resize_box(
        200.0,
        100.0,
        ResizeBoxOptions {
            dx: 100.0,
            dy: 20.0,
            h: 1,
            v: 1,
            keep_aspect: true,
            ..Default::default()
        },
    )
    .expect("resizeBox");
    assert!((w - 300.0).abs() < 1e-6);
    assert!((h - 150.0).abs() < 1e-6);

    let ids = vec!["r1".to_string(), "r2".to_string()];
    let targets = transform_targets(&doc.scenes[0].layers, &ids);
    let sel_box =
        selection_box(&targets, &doc.scenes[0].layers, &doc.scenes, None).expect("sel_box");
    let scaled = selection_transform_from_fields(
        &doc.scenes[0].layers,
        &ids,
        Some(&sel_box),
        &SelectionTransformAction::Scale {
            scale_x: 150.0,
            scale_y: 150.0,
            keep_aspect: false,
            anchor: "top-left".to_string(),
        },
        SelectionTransformHandles::default(),
        &doc.scenes,
        None,
        false,
    )
    .expect("scale from fields");
    assert!(scaled.message.contains("150%"));
    assert_eq!(scaled.changes.len(), 2);

    let rotated = selection_transform_from_fields(
        &doc.scenes[0].layers,
        &ids,
        Some(&sel_box),
        &SelectionTransformAction::Rotate { degrees: 30.0 },
        SelectionTransformHandles::default(),
        &doc.scenes,
        None,
        false,
    )
    .expect("rotate from fields");
    assert!(rotated.message.contains("30 degrees"));
    assert_eq!(rotated.changes.len(), 2);
}

// ---------------------------------------------------------------------------
// 12. All 12 Audio, Caption, Beat, Sequence, Speech, Mix, Music, SFX & Sync Ops
// ---------------------------------------------------------------------------

fn make_media_layer(
    id: &str,
    name: &str,
    layer_type: LayerType,
    src: &str,
    start: f64,
    dur: f64,
    src_dur: f64,
) -> Layer {
    let mut l = create_layer_with_id(layer_type, id);
    l.name = name.to_string();
    l.src = src.to_string();
    l.media_start = start;
    l.media_duration = dur;
    l.media_source_duration = src_dur;
    l.volume = 1.0;
    l
}

#[test]
fn audio_ops_set_cues_add_captions_detect_beats_and_add_sequence() {
    let fonts = test_fonts();
    let ctx = OperationContext {
        fonts: Some(&fonts),
        ..Default::default()
    };

    let mut doc = doc_with_scene("s1");
    doc.scenes[0].duration = 8.0;
    let mut s2 = create_scene_with_id("s2");
    s2.name = "Outro".to_string();
    s2.width = 1280.0;
    s2.height = 720.0;
    s2.duration = 4.0;
    doc.scenes.push(s2);
    doc.scenes[0].layers.push(make_media_layer(
        "song",
        "Track",
        LayerType::Audio,
        "/api/media/track.mp3",
        0.0,
        8.0,
        20.0,
    ));

    let beats: Vec<f64> = (0..16).map(|i| i as f64 * 0.5).collect();
    let res = apply_operations(
        &doc,
        &[
            json!({
                "type": "set_cues",
                "cues": [
                    { "name": "intro", "time": 0.5, "kind": "marker" },
                    { "name": "chorus", "time": 2.0, "kind": "marker" }
                ]
            }),
            json!({
                "type": "add_captions",
                "sceneId": "s1",
                "name": "Captions",
                "text": "1\n00:00:00,500 --> 00:00:02,500\nHello from kino\n\n2\n00:00:03,000 --> 00:00:05,500\nMotion designed cleanly\n",
                "look": "clean"
            }),
            json!({
                "type": "detect_beats",
                "sceneId": "s1",
                "layerId": "song",
                "rhythm": true,
                "analysis": {
                    "version": 1,
                    "duration": 8.0,
                    "bpm": 120.0,
                    "period": 0.5,
                    "beats": beats,
                    "onsets": [],
                    "confidence": 0.92
                }
            }),
            json!({
                "type": "add_sequence",
                "scenes": ["s1", "s2"],
                "transition": { "type": "crossfade", "duration": 0.5 },
                "properties": { "id": "seq1", "name": "Master Edit" }
            }),
        ],
        &ctx,
    )
    .expect("set_cues + add_captions + detect_beats + add_sequence");

    let cues = res.document.cues.as_deref().unwrap_or(&[]);
    assert!(cues.iter().any(|c| c.name == "intro"));
    assert!(cues.iter().any(|c| c.name == "chorus"));
    assert!(cues.iter().any(|c| c.kind == kino_schema::CueKind::Beat));
    assert!(cues.iter().any(|c| c.kind == kino_schema::CueKind::Line));
    assert!(res.document.rhythm.is_some());
    assert!(
        res.document.scenes[0]
            .layers
            .iter()
            .any(|l| l.name == "Captions" && l.layer_type == LayerType::Group)
    );
    let seq = res
        .document
        .scenes
        .iter()
        .find(|s| s.id == "seq1")
        .expect("sequence scene");
    assert_eq!(seq.name, "Master Edit");
    assert!(
        res.reports
            .iter()
            .any(|r| r.operation_type == "add_captions")
    );
    assert!(
        res.reports
            .iter()
            .any(|r| r.operation_type == "detect_beats")
    );
    assert!(
        res.reports
            .iter()
            .any(|r| r.operation_type == "add_sequence")
    );
}

#[test]
fn audio_ops_cut_speech_sync_clips_duck_audio_place_broll_and_keep_line() {
    let ctx = OperationContext::default();
    let mut doc = doc_with_scene("s1");
    doc.scenes[0].duration = 10.0;
    doc.scenes[0].layers.push(make_media_layer(
        "song",
        "Music",
        LayerType::Audio,
        "/api/media/song.mp3",
        0.0,
        10.0,
        30.0,
    ));
    doc.scenes[0].layers.push(make_media_layer(
        "vo",
        "Voiceover",
        LayerType::Audio,
        "/api/media/vo.wav",
        0.0,
        8.0,
        8.0,
    ));
    doc.scenes[0].layers.push(make_media_layer(
        "cam2",
        "Camera B",
        LayerType::Video,
        "/api/media/cam2.mp4",
        0.0,
        8.0,
        20.0,
    ));
    doc.scenes[0].layers.push(make_media_layer(
        "broll1",
        "Ocean Shot",
        LayerType::Video,
        "/api/media/ocean.mp4",
        0.0,
        3.0,
        10.0,
    ));
    doc.scenes[0].layers.push(make_media_layer(
        "clip1",
        "Interview Clip",
        LayerType::Video,
        "/api/media/interview.mp4",
        0.0,
        10.0,
        10.0,
    ));

    let vo_transcript = json!({
        "words": [
            { "text": "Hello", "start": 0.5, "end": 0.9, "p": 0.99 },
            { "text": "um", "start": 1.0, "end": 1.3, "p": 0.95 },
            { "text": "look", "start": 1.4, "end": 1.8, "p": 0.99 },
            { "text": "at", "start": 1.85, "end": 2.0, "p": 0.99 },
            { "text": "the", "start": 2.05, "end": 2.2, "p": 0.99 },
            { "text": "ocean", "start": 2.3, "end": 2.9, "p": 0.99 }
        ]
    });
    let clip_transcript = json!({
        "words": [
            { "text": "This", "start": 4.0, "end": 4.3, "p": 0.99 },
            { "text": "line", "start": 4.35, "end": 4.7, "p": 0.99 },
            { "text": "stays", "start": 4.75, "end": 5.3, "p": 0.99 }
        ]
    });

    let res = apply_operations(
        &doc,
        &[
            json!({
                "type": "sync_clips",
                "sceneId": "s1",
                "layerId": "cam2",
                "toId": "vo",
                "at": { "layer": 3.0, "to": 1.0 }
            }),
            json!({
                "type": "place_broll",
                "sceneId": "s1",
                "speechId": "vo",
                "layerIds": ["broll1"],
                "about": ["ocean"],
                "transcript": vo_transcript
            }),
            json!({
                "type": "duck_audio",
                "sceneId": "s1",
                "layerId": "song",
                "under": "vo",
                "to": 0.3,
                "speech": { "vo": vo_transcript }
            }),
            json!({
                "type": "cut_speech",
                "sceneId": "s1",
                "layerId": "vo",
                "words": [1],
                "ripple": false,
                "transcript": vo_transcript
            }),
            json!({
                "type": "keep_line",
                "sceneId": "s1",
                "layerId": "clip1",
                "line": "This line stays",
                "duckId": null,
                "subtitle": true,
                "transcript": clip_transcript
            }),
        ],
        &ctx,
    )
    .expect("sync_clips + place_broll + duck_audio + cut_speech + keep_line");

    assert!(res.reports.iter().any(|r| r.operation_type == "sync_clips"));
    assert!(
        res.reports
            .iter()
            .any(|r| r.operation_type == "place_broll")
    );
    assert!(res.reports.iter().any(|r| r.operation_type == "duck_audio"));
    assert!(res.reports.iter().any(|r| r.operation_type == "cut_speech"));
    assert!(res.reports.iter().any(|r| r.operation_type == "keep_line"));

    let cam2 = res.document.scenes[0]
        .layers
        .iter()
        .find(|l| l.id == "cam2")
        .unwrap();
    assert!((cam2.media_offset - 2.0).abs() < 1e-3);

    let song = res.document.scenes[0]
        .layers
        .iter()
        .find(|l| l.id == "song")
        .unwrap();
    assert!(!song.animations.is_empty());

    let clip1 = res.document.scenes[0]
        .layers
        .iter()
        .find(|l| l.id == "clip1")
        .unwrap();
    assert!(clip1.animations.iter().any(|a| a.name() == "Line up"));
}

#[test]
fn audio_ops_fit_music_place_sounds_song_move_and_piece_propagation() {
    let ctx = OperationContext::default();
    let mut doc = doc_with_scene("s1");
    doc.scenes[0].duration = 10.0;
    doc.scenes[0].layers.push(make_media_layer(
        "song",
        "Song",
        LayerType::Audio,
        "/api/media/song.mp3",
        0.0,
        20.0,
        20.0,
    ));

    let beats: Vec<f64> = (0..40).map(|i| i as f64 * 0.5).collect();
    let bar_lines: Vec<f64> = (0..10).map(|i| i as f64 * 2.0).collect();
    let momentary = vec![-14.0; 105];

    let res = apply_operations(
        &doc,
        &[
            json!({
                "type": "fit_music",
                "sceneId": "s1",
                "layerId": "song",
                "payoff": 4.0,
                "end": 10.0,
                "shape": {
                    "sections": [
                        { "kind": "intro", "at": 0.0, "weight": 0.4, "bar": 0 },
                        { "kind": "drop", "at": 8.0, "weight": 0.95, "bar": 4 },
                        { "kind": "outro", "at": 16.0, "weight": 0.3, "bar": 8 }
                    ],
                    "seams": [],
                    "seconds": 20.0,
                    "whole": true,
                    "bars": {
                        "lines": bar_lines,
                        "all": [-18.0, -18.0, -16.0, -14.0, -9.0, -9.0, -10.0, -10.0, -16.0, -18.0],
                        "out": [],
                        "hits": []
                    }
                },
                "analysis": {
                    "version": 1,
                    "duration": 20.0,
                    "bpm": 120.0,
                    "period": 0.5,
                    "beats": beats,
                    "onsets": [],
                    "confidence": 0.9
                }
            }),
            json!({
                "type": "place_sounds",
                "sceneId": "s1",
                "beds": ["song"],
                "song": "song",
                "levels": {
                    "song": { "step": 0.1, "momentary": momentary }
                },
                "sounds": [{
                    "at": 2.0,
                    "kind": "whoosh",
                    "src": "/api/media/whoosh.wav",
                    "name": "Whoosh",
                    "duration": 0.6,
                    "level": -18.0,
                    "peak": -4.0
                }]
            }),
            json!({
                "type": "song_move",
                "sceneId": "s1",
                "layerId": "song",
                "moves": [{
                    "move": "gap",
                    "at": 4.0,
                    "beats": 1.0,
                    "why": "let the payoff breathe"
                }]
            }),
        ],
        &ctx,
    )
    .expect("fit_music + place_sounds + song_move");

    assert!(res.reports.iter().any(|r| r.operation_type == "fit_music"));
    assert!(
        res.reports
            .iter()
            .any(|r| r.operation_type == "place_sounds")
    );
    assert!(res.reports.iter().any(|r| r.operation_type == "song_move"));
    assert!(
        res.document.scenes[0]
            .layers
            .iter()
            .any(|l| l.id == "sfx-whoosh-1")
    );

    // Verify song_piece_operations propagates volume updates across split song pieces!
    let split_pieces: Vec<&Layer> = res.document.scenes[0]
        .layers
        .iter()
        .filter(|l| {
            l.id == "song"
                || l.extra.get("fitMusic").and_then(serde_json::Value::as_str) == Some("song")
        })
        .collect();
    assert!(
        split_pieces.len() >= 2,
        "expected gap move to split song into >= 2 pieces"
    );

    let updated = apply_operations(
        &res.document,
        &[json!({
            "type": "update_layer",
            "sceneId": "s1",
            "layerId": "song",
            "properties": { "volume": 0.45 }
        })],
        &ctx,
    )
    .expect("propagate volume to song pieces");

    for piece in updated.document.scenes[0].layers.iter().filter(|l| {
        l.id == "song"
            || l.extra.get("fitMusic").and_then(serde_json::Value::as_str) == Some("song")
    }) {
        assert!(
            (piece.volume - 0.45).abs() < 1e-6,
            "expected piece {} volume 0.45, got {}",
            piece.id,
            piece.volume
        );
    }
}

#[test]
fn smart_add_scene_defaults_and_explicit_overrides() {
    // Schema default remains untouched (640x360, #ffffff).
    let schema_scene = create_scene_with_id("raw");
    assert_eq!(schema_scene.width, 640.0);
    assert_eq!(schema_scene.height, 360.0);
    assert_eq!(schema_scene.background, Paint::Solid("#ffffff".to_string()));

    // Empty document + minimal add_scene gets 1920x1080, 30fps, seeded background.
    let mut empty = create_document();
    empty.id = "proj-smart-defaults".to_string();
    empty.fps = None;
    empty.scenes.clear();
    let ctx = OperationContext::default();
    let res = apply_operations(
        &empty,
        &[
            json!({ "type": "add_scene", "properties": { "id": "s1", "name": "Intro" } }),
            json!({ "type": "add_scene", "properties": { "id": "s2", "name": "Inherited" } }),
            json!({
                "type": "add_scene",
                "properties": {
                    "id": "s3",
                    "name": "Explicit",
                    "width": 1080.0,
                    "height": 1920.0,
                    "fps": 24,
                    "background": "#123456"
                }
            }),
        ],
        &ctx,
    )
    .expect("add_scene smart defaults");

    let s1 = &res.document.scenes[0];
    let s2 = &res.document.scenes[1];
    let s3 = &res.document.scenes[2];
    let expected_bg = kino_geom::seeded_style_for_project(&empty.id, &[], &[]).bg;
    assert_eq!((s1.width, s1.height), (1920.0, 1080.0));
    assert_eq!(s1.background, Paint::Solid(expected_bg.to_string()));
    assert_eq!((s2.width, s2.height), (1920.0, 1080.0));
    assert_eq!((s3.width, s3.height), (1080.0, 1920.0));
    assert_eq!(s3.background, Paint::Solid("#123456".to_string()));
    assert_eq!(res.document.fps.unwrap().as_f64(), 24.0);
}

#[test]
fn smart_add_layer_defaults_media_text_and_shapes() {
    let mut doc = create_document();
    doc.id = "proj-layer-defaults".to_string();
    let mut scene = create_scene_with_id("s1");
    scene.width = 1920.0;
    scene.height = 1080.0;
    scene.duration = 5.0;
    scene.background = Paint::Solid("#0E0F11".to_string());
    doc.scenes = vec![scene];

    let mut ctx = OperationContext::default();
    ctx.media_by_id.insert(
        "cccccccc-cccc-cccc-cccc-cccccccccccc.mp4".to_string(),
        UploadedMediaRecord {
            id: "cccccccc-cccc-cccc-cccc-cccccccccccc.mp4".to_string(),
            src: "/api/media/cccccccc-cccc-cccc-cccc-cccccccccccc.mp4".to_string(),
            mime: "video/mp4".to_string(),
            name: Some("Clip.mp4".to_string()),
            duration: Some(3.2),
            animated: None,
            frame_count: None,
            measurement_succeeded: Some(true),
            log: None,
        },
    );

    let res = apply_operations(
        &doc,
        &[
            json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "video",
                "properties": {
                    "id": "v1",
                    "src": "/api/media/cccccccc-cccc-cccc-cccc-cccccccccccc.mp4",
                    "mediaWidth": 1080.0,
                    "mediaHeight": 1920.0,
                    "mediaOffset": 1.0
                }
            }),
            json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "video",
                "properties": {
                    "id": "v_explicit",
                    "src": "/api/media/cccccccc-cccc-cccc-cccc-cccccccccccc.mp4",
                    "mediaDuration": 99.0
                }
            }),
            json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "image",
                "properties": { "id": "img1", "mediaWidth": 1080.0, "mediaHeight": 1920.0 }
            }),
            json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "text",
                "properties": { "id": "t1", "text": "Headline", "role": "headline" }
            }),
            json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "text",
                "properties": { "id": "t2", "text": "Subtitle", "role": "subhead" }
            }),
            json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "rectangle",
                "properties": { "id": "r1" }
            }),
            json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "ellipse",
                "properties": { "id": "e1" }
            }),
            json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "star",
                "properties": { "id": "st1" }
            }),
        ],
        &ctx,
    )
    .expect("smart add_layer");

    let layers = &res.document.scenes[0].layers;
    let v1 = layers.iter().find(|l| l.id == "v1").unwrap();
    assert_eq!(v1.radius, 0.0);
    assert!(v1.width >= 1920.0 && v1.height >= 1080.0);
    // Omitted mediaDuration defaults to remaining clip duration (3.2 - 1.0 offset = 2.2s).
    assert!((v1.media_duration - 2.2).abs() < 1e-6);

    // Explicit mediaDuration is preserved untouched.
    let v_exp = layers.iter().find(|l| l.id == "v_explicit").unwrap();
    assert!((v_exp.media_duration - 99.0).abs() < 1e-6);

    let img1 = layers.iter().find(|l| l.id == "img1").unwrap();
    assert_eq!(img1.radius, 0.0);
    assert!(img1.width >= 1920.0 && img1.height >= 1080.0);

    let t1 = layers.iter().find(|l| l.id == "t1").unwrap();
    let t2 = layers.iter().find(|l| l.id == "t2").unwrap();
    assert!(t1.font_size > t2.font_size);
    let Paint::Solid(ref t1_fill) = t1.fill else {
        panic!("expected solid text fill");
    };
    let fg = kino_geom::parse_css_color(t1_fill).unwrap();
    let bg = kino_geom::parse_css_color("#0E0F11").unwrap();
    assert!(
        kino_geom::apca_contrast([fg.r, fg.g, fg.b], [bg.r, bg.g, bg.b]).abs() >= 60.0,
        "text fill {t1_fill} lacked APCA contrast on #0E0F11"
    );
    // Second text placed clear of the first inside safe area.
    let safe = kino_geom::safe_area(1920.0, 1080.0);
    assert!(t2.x >= safe.x && t2.y >= safe.y);
    let overlap_x = (t1.x + t1.width).min(t2.x + t2.width) - t1.x.max(t2.x);
    let overlap_y = (t1.y + t1.height).min(t2.y + t2.height) - t1.y.max(t2.y);
    assert!(
        overlap_x <= 0.0 || overlap_y <= 0.0,
        "expected non-overlapping text placement"
    );

    let r1 = layers.iter().find(|l| l.id == "r1").unwrap();
    let e1 = layers.iter().find(|l| l.id == "e1").unwrap();
    let st1 = layers.iter().find(|l| l.id == "st1").unwrap();
    assert_ne!(r1.fill, Paint::Solid("#6c7cff".to_string()));
    assert_ne!(e1.fill, Paint::Solid("#6c7cff".to_string()));
    assert_ne!(st1.fill, Paint::Solid("#6c7cff".to_string()));
}

#[test]
fn frame_shot_accepts_image_and_video_with_focus_and_no_blur_card() {
    let mut scene = create_scene_with_id("s1");
    scene.width = 1920.0;
    scene.height = 1080.0;
    scene.duration = 4.0;

    let mut img = create_layer_with_id(LayerType::Image, "img1");
    img.radius = 24.0;
    img.extra.insert("focus".to_string(), json!([0.5, 0.15]));
    let mut img_center = create_layer_with_id(LayerType::Image, "img2");
    img_center
        .extra
        .insert("focus".to_string(), json!([0.5, 0.85]));

    let taken = std::collections::HashSet::new();
    let top_shot = frame_shot(&scene, &img, 1080.0, 1920.0, &taken).expect("image frame_shot");
    let bot_shot =
        frame_shot(&scene, &img_center, 1080.0, 1920.0, &taken).expect("image frame_shot");
    assert_eq!(top_shot.kind, "fill");
    assert!(top_shot.backdrop.is_none());
    assert_eq!(top_shot.patch.get("radius"), Some(&json!(0.0)));
    assert_eq!(top_shot.patch.get("shadow"), Some(&Value::Null));
    // Higher subject focus shifts crop vertically relative to lower subject focus.
    let y_top = top_shot.patch["y"].as_f64().unwrap();
    let y_bot = bot_shot.patch["y"].as_f64().unwrap();
    assert!(
        y_top > y_bot,
        "expected top focus y ({y_top}) > bottom focus y ({y_bot})"
    );

    // What `mark_subject` keeps for the stretch the clip plays draws the crop to it.
    let mut clip = create_layer_with_id(LayerType::Video, "clip");
    clip.src = "/api/media/wide.mp4".to_string();
    (clip.media_offset, clip.media_duration) = (2.0, 1.0);
    let marks =
        json!([{ "at": 2.5, "box": [2, 20, 18, 60] }, { "at": 9.0, "box": [80, 20, 18, 60] }]);
    let marks = json!({ "src": clip.src, "boxes": marks });
    clip.extra.insert("subjectBoxes".to_string(), marks);
    let shot = frame_shot(&scene, &clip, 1920.0, 804.0, &taken).expect("video frame_shot");
    assert_eq!(shot.patch["x"].as_f64(), Some(0.0), "{:?}", shot.patch);
}

#[test]
fn a_number_that_counts_keeps_its_digits_in_place() {
    let count = |id: &str| {
        json!({ "id": id, "name": "Count", "kind": "counter", "from": 0,
        "to": 888, "start": 0, "duration": 1, "easing": "smooth" })
    };
    let add = |id: &str, properties: Value| {
        json!({ "type": "add_layer", "sceneId": "s1", "layerType": "text",
            "properties": properties.as_object().map(|own| {
                let mut all = own.clone();
                all.insert("id".into(), json!(id));
                all.insert("text".into(), json!("888"));
                all
            }) })
    };
    let ops = [
        add("later", json!({})),
        json!({ "type": "add_animation", "sceneId": "s1", "layerId": "later", "animation": count("a") }),
        add("inline", json!({ "animations": [count("b")] })),
        add(
            "own",
            json!({ "tabularNumbers": false, "animations": [count("c")] }),
        ),
        add("still", json!({})),
    ];
    let fonts = test_fonts();
    let ctx = OperationContext {
        fonts: Some(&fonts),
        ..Default::default()
    };
    let made = apply_operations(&doc_with_scene("s1"), &ops, &ctx).expect("counters");
    let width = |layer: &Layer, text: &str| {
        let mut input = crate::helpers::schema_to_text_input(layer);
        input.text = text.to_string();
        kino_text::layout_text(&input, &fonts)
            .unwrap()
            .natural_width
    };
    for layer in &made.document.scenes[0].layers {
        let steady = (width(layer, "111") - width(layer, "888")).abs() < 0.01;
        assert_eq!(
            steady,
            ["later", "inline"].contains(&layer.id.as_str()),
            "{}",
            layer.id
        );
    }
}

#[test]
fn an_animation_without_a_start_begins_when_its_layer_comes_on() {
    let mut doc = create_document();
    let mut scene = create_scene_with_id("s1");
    scene.duration = 6.0;
    scene.layers = vec![rect_layer("L1", "Late", 100.0, 100.0, 50.0, 50.0)];
    doc.scenes = vec![scene];
    let paint = "fn paint(uv: vec2f) -> vec4f { return vec4f(uv, 0.0, 1.0); }";
    let add = |id: &str, mut op: Value| {
        op["type"] = json!("add_animation");
        op["sceneId"] = json!("s1");
        op["layerId"] = json!("L1");
        op["id"] = json!(id);
        op
    };
    let show = json!({ "kind": "show", "start": 2.5 });
    let ops = [
        add("on", json!({ "animation": show })),
        add("a", json!({ "preset": "fade-in" })),
        add("b", json!({ "effect": "program", "code": paint })),
        add(
            "c",
            json!({ "preset": "fade-in", "start": 0.0, "noStagger": true }),
        ),
    ];
    let res = apply_operations(&doc, &ops, &OperationContext::default()).expect("adds");
    let made = &res.document.scenes[0].layers[0].animations;
    let starts: Vec<_> = made.iter().map(|a| (a.id(), a.start())).collect();
    assert_eq!(starts, [("on", 2.5), ("a", 2.5), ("b", 2.5), ("c", 0.0)]);
}

#[test]
fn add_animation_resolves_semantic_anchors_and_auto_staggers_siblings() {
    let mut doc = create_document();
    doc.rhythm = Some(Rhythm {
        bpm: 120.0,
        offset: 0.25,
    });
    doc.fps = Some(FrameRate::FPS_30);
    doc.cues = Some(vec![Cue {
        name: "drop".to_string(),
        time: 2.5,
        kind: CueKind::Marker,
        layer: None,
        media: None,
        weight: None,
        band: None,
        rank: None,
        downbeat: None,
        fitted: None,
        extra: std::collections::BTreeMap::new(),
    }]);
    let mut scene = create_scene_with_id("s1");
    scene.width = 1920.0;
    scene.height = 1080.0;
    scene.duration = 8.0;

    let mut head = create_layer_with_id(LayerType::Text, "L1");
    head.font_size = 96.0;
    head.role = Some(kino_schema::LayerRole::Headline);
    let mut body = create_layer_with_id(LayerType::Text, "L2");
    body.font_size = 40.0;
    body.role = Some(kino_schema::LayerRole::Body);
    let mut badge = rect_layer("L3", "Badge", 100.0, 500.0, 120.0, 48.0);
    badge.role = Some(kino_schema::LayerRole::Cta);
    let cue_box = rect_layer("L4", "Cue", 300.0, 500.0, 120.0, 48.0);
    scene.layers = vec![head, body, badge, cue_box];
    doc.scenes = vec![scene];

    let ctx = OperationContext::default();
    let res = apply_operations(
        &doc,
        &[
            // Add in reverse order at identical beat anchor -> auto-staggered by hierarchy!
            json!({ "type": "add_animation", "sceneId": "s1", "layerId": "L3", "id": "a3", "preset": "fade-in", "start": "beat:2" }),
            json!({ "type": "add_animation", "sceneId": "s1", "layerId": "L2", "id": "a2", "preset": "fade-in", "start": "beat:2" }),
            json!({ "type": "add_animation", "sceneId": "s1", "layerId": "L1", "id": "a1", "preset": "slide-up", "start": "beat:2" }),
            // Semantic cue + relative anchors.
            json!({ "type": "add_animation", "sceneId": "s1", "layerId": "L4", "id": "a4", "preset": "fade-in", "start": "cue:drop+0.1", "noStagger": true }),
        ],
        &ctx,
    )
    .expect("semantic anchors + auto-stagger");

    let s = &res.document.scenes[0];
    let start_of = |lid: &str, aid: &str| {
        s.layers
            .iter()
            .find(|l| l.id == lid)
            .unwrap()
            .animations
            .iter()
            .find(|a| a.id() == aid)
            .unwrap()
            .start()
    };
    let s1 = start_of("L1", "a1");
    let s2 = start_of("L2", "a2");
    let s3 = start_of("L3", "a3");
    let s4 = start_of("L4", "a4");
    // beat:2 at 120bpm offset 0.25s = 0.75s.
    assert!(
        (s1 - 0.75).abs() < 1e-6,
        "headline should lead at 0.75s, got {s1}"
    );
    assert!(
        (s2 - 0.82).abs() < 1e-6,
        "body should stagger +0.07s, got {s2}"
    );
    assert!(
        (s3 - 0.89).abs() < 1e-6,
        "accent should stagger +0.14s, got {s3}"
    );
    assert!(
        (s4 - 2.6).abs() < 1e-6,
        "cue:drop+0.1 should resolve to 2.6s, got {s4}"
    );

    // `after:L1` and `with:L1+0.1` resolve against existing layer span.
    let rel = apply_operations(
        &res.document,
        &[
            json!({ "type": "add_animation", "sceneId": "s1", "layerId": "L4", "id": "a5", "preset": "fade-in", "start": "with:L1+0.1", "noStagger": true }),
            json!({ "type": "add_animation", "sceneId": "s1", "layerId": "L4", "id": "a6", "preset": "fade-out", "start": "after:L1+0.2", "noStagger": true }),
        ],
        &ctx,
    )
    .expect("relative anchors");
    let l4 = rel.document.scenes[0]
        .layers
        .iter()
        .find(|l| l.id == "L4")
        .unwrap();
    let a5 = l4.animations.iter().find(|a| a.id() == "a5").unwrap();
    let a6 = l4.animations.iter().find(|a| a.id() == "a6").unwrap();
    assert!((a5.start() - 0.85).abs() < 1e-6);
    assert!((a6.start() - (0.75 + 0.38 + 0.2)).abs() < 1e-3);
}

#[test]
fn fit_new_text_uses_unified_portrait_safe_area() {
    let mut scene = create_scene_with_id("p1");
    scene.width = 1080.0;
    scene.height = 1920.0;
    let mut layer = create_layer_with_id(LayerType::Text, "t1");
    layer.x = 120.0;
    layer.y = 300.0;
    layer.font_size = 64.0;
    layer.text =
        "A very long headline that definitely wraps past the portrait safe zone width".to_string();
    let fonts = test_fonts();
    let props = serde_json::Map::new();
    let fitted = fit_new_text(layer, &props, &scene, Some(&fonts));
    let safe = kino_geom::safe_area(1080.0, 1920.0);
    assert_eq!(fitted.width, safe.width);
    assert_eq!(fitted.text_resize, TextResize::Height);
}

#[test]
fn behavior_audio_hits_anticipates_and_peaks_on_transient() {
    let fps = 30.0_f64;
    let total_frames = 90usize;
    let hit_frame = 30usize; // t = 1.0s
    let mut low_levels = vec![0.05; total_frames];
    let mut low_hits = vec![0.0; total_frames];
    low_levels[hit_frame] = 0.95;
    low_levels[hit_frame + 1] = 0.85;
    low_levels[hit_frame + 2] = 0.70;
    low_hits[hit_frame] = 1.0;

    // Deserialize from `.bands`-compatible JSON (matching `AudioBands` with `hits`).
    let level_data: SoundLevelData = serde_json::from_value(json!({
        "rate": fps,
        "all": low_levels,
        "low": low_levels,
        "mid": vec![0.0; total_frames],
        "high": vec![0.0; total_frames],
        "hits": {
            "all": low_hits,
            "low": low_hits,
            "mid": vec![0.0; total_frames],
            "high": vec![0.0; total_frames],
        }
    }))
    .expect("deserialize SoundLevelData with hits");
    let mut sound_levels = std::collections::HashMap::new();
    sound_levels.insert("/api/media/song.mp3".to_string(), level_data);

    let build_doc = |lead: Option<u32>, attack: Option<u32>, release: Option<u32>| {
        let mut doc = doc_with_scene("s1");
        doc.fps = Some(FrameRate::FPS_30);
        doc.scenes[0].duration = 3.0;
        let song = make_media_layer(
            "song",
            "Song",
            LayerType::Audio,
            "/api/media/song.mp3",
            0.0,
            3.0,
            3.0,
        );
        let mut card = rect_layer("card", "Card", 100.0, 100.0, 400.0, 300.0);
        card.scale_x = 1.0;
        card.scale_y = 1.0;
        let mut anim: TimedAnimation = serde_json::from_value(json!({
            "id": "a1",
            "name": "Hit pulse",
            "start": 0.0,
            "duration": 3.0,
            "easing": "linear",
            "from": { "scaleX": 1.0 },
            "to": { "scaleX": 1.0 },
            "enabled": true
        }))
        .expect("timed animation");
        anim.behavior = Some(kino_schema::BehaviorSpec {
            audio: Some(kino_schema::AudioBehavior {
                layer: "song".to_string(),
                band: Some(kino_schema::AudioBand::Low),
                amount: kino_schema::AmountSpec::Scalar(0.25),
                smoothing: Some(0.15),
                hits: Some(true),
                lead,
                attack,
                release,
                shake: None,
                levels: None,
            }),
            ..Default::default()
        });
        card.animations.push(Animation::Custom(anim));
        doc.scenes[0].layers = vec![song, card];
        doc
    };

    // Default `hits: true` anticipates into the transient (-2..0 frames) and peaks right on frame 30.
    let mut doc = build_doc(None, None, None);
    refresh_behavior_links(&mut doc, Some(&sound_levels)).expect("refresh default hit link");
    let card = &doc.scenes[0].layers[1];
    let Animation::Custom(anim) = &card.animations[0] else {
        panic!("expected custom anim");
    };
    let levels = anim
        .behavior
        .as_ref()
        .unwrap()
        .audio
        .as_ref()
        .unwrap()
        .levels
        .as_ref()
        .expect("baked levels");
    assert_eq!(levels["shaped"], json!(true));

    let ctx = kino_anim::EvalContext::default();
    let scales: Vec<f64> = (0..total_frames)
        .map(|f| {
            kino_anim::evaluate_layer(card, f as f64 / fps, &ctx)
                .unwrap()
                .scale_x
        })
        .collect();
    // Motion leans into the hit: already rising at hit_frame - 1 (1 frame before transient).
    assert!(
        scales[hit_frame - 1] > 1.01,
        "expected anticipation rise 1 frame before hit, got {}",
        scales[hit_frame - 1]
    );
    let peak_frame = scales
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.total_cmp(b))
        .unwrap()
        .0;
    let delta_frames = peak_frame as i32 - hit_frame as i32;
    assert!(
        (-3..=1).contains(&delta_frames),
        "expected hit-locked peak within -3..+1 frames of transient, got {delta_frames} (peak={peak_frame}, hit={hit_frame})"
    );
    assert_eq!(
        peak_frame, hit_frame,
        "default hits should peak on hit frame"
    );
    assert!((scales[peak_frame] - 1.25).abs() < 1e-3);
    // Decays smoothly after release (6 frames).
    assert!((scales[hit_frame + 7] - 1.0).abs() < 1e-3);

    // Explicit negative-frame lead anticipation: lead=3, attack=1 peaks 2 frames before the hit (-2).
    let mut early_doc = build_doc(Some(3), Some(1), Some(4));
    refresh_behavior_links(&mut early_doc, Some(&sound_levels)).expect("refresh early lead link");
    let early_card = &early_doc.scenes[0].layers[1];
    let early_scales: Vec<f64> = (0..total_frames)
        .map(|f| {
            kino_anim::evaluate_layer(early_card, f as f64 / fps, &ctx)
                .unwrap()
                .scale_x
        })
        .collect();
    let early_peak = early_scales
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.total_cmp(b))
        .unwrap()
        .0;
    let early_delta = early_peak as i32 - hit_frame as i32;
    assert_eq!(
        early_delta, -2,
        "lead=3 attack=1 should peak 2 frames before transient (-2)"
    );
    assert!((early_scales[early_peak] - 1.25).abs() < 1e-3);
}

#[test]
fn behavior_audio_without_hit_fields_preserves_raw_levels() {
    let mut doc = doc_with_scene("s1");
    doc.scenes[0].duration = 1.0;
    let song = make_media_layer(
        "song",
        "Song",
        LayerType::Audio,
        "/api/media/song.mp3",
        0.0,
        1.0,
        1.0,
    );
    let mut card = rect_layer("card", "Card", 0.0, 0.0, 200.0, 200.0);
    let mut anim: TimedAnimation = serde_json::from_value(json!({
        "id": "a1",
        "name": "Energy",
        "start": 0.0,
        "duration": 1.0,
        "easing": "linear",
        "from": { "opacity": 0.5 },
        "to": { "opacity": 0.5 },
        "enabled": true
    }))
    .expect("timed animation");
    anim.behavior = Some(kino_schema::BehaviorSpec {
        audio: Some(kino_schema::AudioBehavior {
            layer: "song".to_string(),
            band: Some(kino_schema::AudioBand::All),
            amount: kino_schema::AmountSpec::Scalar(0.5),
            smoothing: Some(0.1),
            hits: None,
            lead: None,
            attack: None,
            release: None,
            shake: None,
            levels: None,
        }),
        ..Default::default()
    });
    card.animations.push(Animation::Custom(anim));
    doc.scenes[0].layers = vec![song, card];

    let mut sound_levels = std::collections::HashMap::new();
    sound_levels.insert(
        "/api/media/song.mp3".to_string(),
        SoundLevelData {
            rate: 30.0,
            all: vec![0.4; 31],
            ..Default::default()
        },
    );
    refresh_behavior_links(&mut doc, Some(&sound_levels)).expect("refresh raw levels");
    let Animation::Custom(anim) = &doc.scenes[0].layers[1].animations[0] else {
        panic!("expected custom anim");
    };
    let levels = anim
        .behavior
        .as_ref()
        .unwrap()
        .audio
        .as_ref()
        .unwrap()
        .levels
        .as_ref()
        .unwrap();
    assert!(levels.get("shaped").is_none());
    assert_eq!(levels["values"][0], json!(0.4));
}

#[test]
fn add_and_update_layer_wire_jl_cut_audio_fx_and_auto_tail_fade() {
    let mut doc = create_document();
    doc.scenes[0].id = "s1".to_string();
    doc.scenes[0].duration = 8.0;
    let ctx = OperationContext::default();

    // 1. add_layer with J/L-cut handles and full AudioFxRack on video + music bed auto tail fade.
    let res = apply_operations(
        &doc,
        &[
            json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "video",
                "properties": {
                    "id": "v1",
                    "name": "Interview",
                    "src": "/media/interview.mp4",
                    "mediaStart": 1.0,
                    "mediaDuration": 3.0,
                    "mediaOffset": 1.0,
                    "mediaSourceDuration": 6.0,
                    "audioLead": 0.5,
                    "audioTrail": 0.6,
                    "audioFx": {
                        "eq": {
                            "lowShelf": { "freqHz": 90.0, "gainDb": -2.0, "q": 0.707 },
                            "highMid": { "freqHz": 3000.0, "gainDb": 2.5, "q": 1.2 }
                        },
                        "reverb": {
                            "mix": 0.2,
                            "decayS": 1.1,
                            "damping": 0.4,
                            "preDelayMs": 10.0,
                            "roomSize": 0.9
                        },
                        "stereoWidth": 1.1
                    }
                }
            }),
            json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "audio",
                "properties": {
                    "id": "bgm",
                    "name": "Music Bed",
                    "src": "/media/song.mp3",
                    "mediaStart": 0.0,
                    "mediaDuration": 8.0,
                    "volume": 0.7,
                    "audioFx": {
                        "sidechain": {
                            "sourceLayerId": "v1",
                            "thresholdDb": -24.0,
                            "ratio": 5.0,
                            "midrangeOnly": true,
                            "midLowHz": 1000.0,
                            "midHighHz": 4000.0
                        }
                    }
                }
            }),
        ],
        &ctx,
    )
    .expect("add_layer with audioLead/audioTrail/audioFx");

    let v1 = res.document.scenes[0]
        .layers
        .iter()
        .find(|l| l.id == "v1")
        .unwrap();
    assert!((v1.audio_lead_s - 0.5).abs() < 1e-6);
    assert!((v1.audio_trail_s - 0.6).abs() < 1e-6);
    let v1_fx = v1.audio_fx.as_ref().expect("v1 audioFx");
    assert_eq!(v1_fx.stereo_width, Some(1.1));
    assert!(v1_fx.reverb.is_some());
    assert!(v1_fx.eq.is_some());

    // First-pass long audio bed automatically gets a smooth tail fade ending at scene end
    // so music_hard_stop never triggers.
    let bgm = res.document.scenes[0]
        .layers
        .iter()
        .find(|l| l.id == "bgm")
        .unwrap();
    assert!(
        bgm.animations.iter().any(|a| match a {
            Animation::Custom(t) => {
                (t.start + t.duration - 8.0).abs() < 0.05
                    && t.to.get("volume").and_then(serde_json::Value::as_f64) == Some(0.0)
            }
            _ => false,
        }),
        "expected auto tail fade-out on first-pass audio bed: {:?}",
        bgm.animations
    );
    // It starts from the level the song has there, so a song silenced before the end stays silent.
    let level = |song: &Layer, time: f64| kino_anim::volume_at(song, time);
    assert!((level(bgm, 7.7) - 0.7).abs() < 1e-6 && level(bgm, 7.9) < 0.7);
    let mut silenced = bgm.clone();
    let down = json!({
        "id": "down", "name": "down", "kind": "custom", "start": 5.0, "duration": 0.3,
        "easing": "linear", "from": { "volume": 0.7 }, "to": { "volume": 0.0 }
    });
    let down: Animation = serde_json::from_value(down).expect("a volume move");
    silenced.animations.push(down);
    for time in [5.5, 7.74, 7.76, 7.85, 7.99] {
        assert!(
            level(&silenced, time) < 1e-6,
            "{time}: {}",
            level(&silenced, time)
        );
    }

    // The fade stays at the end when the bed's length, its scene's length or its file changes. One
    // that was moved by hand stays there.
    let fades = |doc: &Document| -> Vec<(f64, f64)> {
        let layers = &doc.scenes[0].layers;
        let bed = layers.iter().find(|l| l.id == "bgm").expect("the bed");
        let end = |t: &TimedAnimation| (t.start, t.start + t.duration);
        let custom = bed.animations.iter().filter_map(|a| match a {
            Animation::Custom(t) => Some(end(t)),
            _ => None,
        });
        custom.collect()
    };
    let file = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb.mp3";
    let song = json!({ "id": file, "src": format!("/api/media/{file}"), "mime": "audio/mpeg",
        "duration": 6.0 });
    let song: UploadedMediaRecord = serde_json::from_value(song).expect("a file");
    let mut files = OperationContext::default();
    files.media_by_id.insert(song.id.clone(), song);
    let after = |doc: &Document, op: serde_json::Value| {
        let done = apply_operations(doc, &[op], &files);
        done.expect("a change to the bed").document
    };
    let bed = |props: serde_json::Value| json!({ "type": "update_layer", "sceneId": "s1", "layerId": "bgm", "properties": props });
    let short = after(&res.document, bed(json!({ "mediaDuration": 5.0 })));
    assert_eq!(fades(&short), [(4.75, 5.0)]);
    let long = after(&short, bed(json!({ "mediaDuration": 7.0 })));
    assert_eq!(fades(&long), [(6.75, 7.0)]);
    let swap = json!({ "type": "replace_media", "sceneId": "s1", "layerId": "bgm",
        "mediaId": file });
    assert_eq!(fades(&after(&long, swap)), [(5.75, 6.0)]);
    let cut = json!({ "type": "update_scene", "sceneId": "s1", "properties": { "duration": 6.5 } });
    let cut = after(&long, cut);
    assert_eq!(fades(&cut), [(6.25, 6.5)]);
    let back =
        json!({ "type": "update_scene", "sceneId": "s1", "properties": { "duration": 9.0 } });
    assert_eq!(fades(&after(&cut, back)), [(6.75, 7.0)]);
    let mut moved = long.clone();
    let its = moved.scenes[0].layers.iter_mut().find(|l| l.id == "bgm");
    if let Some(Animation::Custom(t)) = its.and_then(|l| l.animations.first_mut()) {
        t.start = 5.0;
    }
    assert_eq!(
        fades(&after(&moved, bed(json!({ "mediaDuration": 8.0 })))),
        [(5.0, 5.25)]
    );

    // 2. update_layer modifies J/L-cut and clears audioFx with null.
    let upd = apply_operations(
        &res.document,
        &[json!({
            "type": "update_layer",
            "sceneId": "s1",
            "layerId": "v1",
            "properties": {
                "audioLead": 0.25,
                "audioTrail": null,
                "audioFx": null
            }
        })],
        &ctx,
    )
    .expect("update_layer J/L-cut and audioFx");
    let v1_after = upd.document.scenes[0]
        .layers
        .iter()
        .find(|l| l.id == "v1")
        .unwrap();
    assert!((v1_after.audio_lead_s - 0.25).abs() < 1e-6);
    assert_eq!(v1_after.audio_trail_s, 0.0);
    assert!(v1_after.audio_fx.is_none());

    // 3. Validation rejects J/L-cut or audioFx on non-media layers and out-of-range values.
    let bad_layer = apply_operations(
        &doc,
        &[json!({
            "type": "add_layer",
            "sceneId": "s1",
            "layerType": "text",
            "properties": { "text": "Hello", "audioLead": 0.5 }
        })],
        &ctx,
    );
    assert!(bad_layer.is_err(), "audioLead on text layer must fail");

    let bad_delay = apply_operations(
        &doc,
        &[json!({
            "type": "add_layer",
            "sceneId": "s1",
            "layerType": "audio",
            "properties": {
                "src": "/media/a.wav",
                "audioFx": { "delay": { "feedback": 1.2 } }
            }
        })],
        &ctx,
    );
    assert!(bad_delay.is_err(), "delay feedback > 0.95 must fail");
}

#[test]
fn phase5_layers_camera_depth_material_procedural_textpath_depthcut_stemmix() {
    let doc = doc_with_scene("s1");
    let ctx = OperationContext::default();

    // 1. add_layer for camera, procedural backdrop, stylized text-on-path + depthCut, and stemMix audio.
    let res = apply_operations(
        &doc,
        &[
            json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "camera",
                "properties": {
                    "id": "cam1",
                    "z": -80.0,
                    "camera": {
                        "fovDeg": 38.0,
                        "focalLengthMm": 50.0,
                        "focusDistance": 120.0,
                        "apertureFstop": 2.0,
                        "handheldShake": 0.12,
                        "handheldFreqHz": 1.8,
                        "panDeg": 6.0,
                        "tiltDeg": -2.0,
                        "rollDeg": 0.5,
                        "dofStrength": 0.55
                    }
                }
            }),
            json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "rectangle",
                "properties": {
                    "id": "bg1",
                    "z": 350.0,
                    "procedural": {
                        "preset": "liquid-metal",
                        "speed": 1.2,
                        "scale": 1.8,
                        "detail": 0.65,
                        "contrast": 1.25,
                        "seed": 9,
                        "colorA": "#0b1120",
                        "colorB": "#6366f1",
                        "colorC": "#ec4899",
                        "intensity": 0.95
                    }
                }
            }),
            json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "text",
                "properties": {
                    "id": "title1",
                    "text": "DEPTH KINETIC",
                    "z": 60.0,
                    "material": {
                        "kind": "extrude",
                        "depthPx": 16.0,
                        "bevelPx": 3.0,
                        "lightAngleDeg": 300.0,
                        "roughness": 0.2,
                        "metallic": 0.8,
                        "refraction": 0.0,
                        "tint": "#f8fafc",
                        "intensity": 1.1
                    },
                    "textPath": {
                        "kind": "arc",
                        "radius": 280.0,
                        "amplitude": 24.0,
                        "frequency": 1.0,
                        "offset": 0.05,
                        "alignToTangent": true
                    },
                    "depthCut": {
                        "zThreshold": 0.45,
                        "feather": 0.05,
                        "invert": false,
                        "dofFromDepth": 0.4,
                        "mediaLayerId": "fg-clip"
                    }
                }
            }),
            json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "audio",
                "properties": {
                    "id": "music1",
                    "src": "/api/media/beat.wav",
                    "mediaStart": 0.0,
                    "mediaDuration": 4.0,
                    "stemMix": {
                        "vocalsDb": -14.0,
                        "drumsDb": 2.0,
                        "bassDb": -1.5,
                        "otherDb": 0.0,
                        "duckVocalsUnderVoiceDb": 10.0,
                        "drumDropoutWindows": [[1.0, 1.5], [2.5, 3.0]]
                    }
                }
            }),
        ],
        &ctx,
    )
    .expect("add_layer Phase 5 fields");

    let layers = &res.document.scenes[0].layers;
    let cam = layers.iter().find(|l| l.id == "cam1").unwrap();
    assert_eq!(cam.layer_type, LayerType::Camera);
    assert_eq!(cam.x, 0.0);
    assert_eq!(cam.width, 1280.0);
    assert_eq!(cam.height, 720.0);
    assert_eq!(cam.z, -80.0);
    assert_eq!(cam.camera.unwrap().fov_deg, 38.0);
    assert_eq!(cam.camera.unwrap().dof_strength, 0.55);

    let bg = layers.iter().find(|l| l.id == "bg1").unwrap();
    assert_eq!(bg.z, 350.0);
    assert_eq!(
        bg.procedural.as_ref().unwrap().preset,
        kino_schema::ProceduralBackdropPreset::LiquidMetal
    );

    let title = layers.iter().find(|l| l.id == "title1").unwrap();
    assert_eq!(title.z, 60.0);
    assert_eq!(
        title.material_spec().unwrap().kind,
        kino_schema::LayerMaterialKind::Extrude
    );
    assert_eq!(
        title.text_path.as_ref().unwrap().kind,
        kino_schema::TextPathKind::Arc
    );
    assert_eq!(
        title.depth_cut.as_ref().unwrap().media_layer_id.as_deref(),
        Some("fg-clip")
    );

    let music = layers.iter().find(|l| l.id == "music1").unwrap();
    assert_eq!(
        music.stem_mix.as_ref().unwrap().drum_dropout_windows,
        vec![(1.0, 1.5), (2.5, 3.0)]
    );

    // 2. update_layer shallow-merges camera, normalizes shorthand material, updates textPath/stemMix,
    //    and update_layers updates z across multiple layers at once.
    let updated = apply_operations(
        &res.document,
        &[
            json!({
                "type": "update_layer",
                "sceneId": "s1",
                "layerId": "cam1",
                "properties": {
                    "camera": { "panDeg": 18.0 }
                }
            }),
            json!({
                "type": "update_layer",
                "sceneId": "s1",
                "layerId": "title1",
                "properties": {
                    "material": "chrome",
                    "textPath": {
                        "kind": "wave",
                        "amplitude": 40.0,
                        "frequency": 2.0
                    },
                    "depthCut": null
                }
            }),
            json!({
                "type": "update_layer",
                "sceneId": "s1",
                "layerId": "music1",
                "properties": {
                    "stemMix": {
                        "vocalsDb": -24.0,
                        "drumsDb": 0.0,
                        "bassDb": 0.0,
                        "otherDb": 0.0,
                        "duckVocalsUnderVoiceDb": 8.0,
                        "drumDropoutWindows": []
                    }
                }
            }),
            json!({
                "type": "update_layers",
                "sceneId": "s1",
                "layerIds": ["bg1", "title1"],
                "properties": {
                    "z": 125.0
                }
            }),
        ],
        &ctx,
    )
    .expect("update_layer and update_layers Phase 5 fields");

    let u_layers = &updated.document.scenes[0].layers;
    let u_cam = u_layers.iter().find(|l| l.id == "cam1").unwrap();
    assert_eq!(u_cam.camera.unwrap().pan_deg, 18.0);
    // Shallow merge preserved fovDeg from initial creation.
    assert_eq!(u_cam.camera.unwrap().fov_deg, 38.0);

    let u_title = u_layers.iter().find(|l| l.id == "title1").unwrap();
    assert_eq!(u_title.z, 125.0);
    assert_eq!(
        u_title.material_spec().unwrap().kind,
        kino_schema::LayerMaterialKind::Chrome
    );
    assert_eq!(
        u_title.text_path.as_ref().unwrap().kind,
        kino_schema::TextPathKind::Wave
    );
    assert!(u_title.depth_cut.is_none());

    let u_bg = u_layers.iter().find(|l| l.id == "bg1").unwrap();
    assert_eq!(u_bg.z, 125.0);

    let u_music = u_layers.iter().find(|l| l.id == "music1").unwrap();
    assert_eq!(u_music.stem_mix.as_ref().unwrap().vocals_db, -24.0);

    // 3. Validation rejects wrong layer types and out-of-bounds parameters.
    assert!(
        apply_operations(
            &doc,
            &[json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "rectangle",
                "properties": { "camera": { "fovDeg": 50.0 } }
            })],
            &ctx,
        )
        .is_err(),
        "camera on rectangle must fail"
    );
    assert!(
        apply_operations(
            &doc,
            &[json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "rectangle",
                "properties": { "textPath": { "kind": "arc" } }
            })],
            &ctx,
        )
        .is_err(),
        "textPath on rectangle must fail"
    );
    assert!(
        apply_operations(
            &doc,
            &[json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "text",
                "properties": { "stemMix": { "vocalsDb": -6.0 } }
            })],
            &ctx,
        )
        .is_err(),
        "stemMix on text must fail"
    );
    assert!(
        apply_operations(
            &doc,
            &[json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "camera",
                "properties": { "camera": { "fovDeg": 200.0 } }
            })],
            &ctx,
        )
        .is_err(),
        "out-of-range camera.fovDeg must fail"
    );
    assert!(
        apply_operations(
            &doc,
            &[json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "rectangle",
                "properties": { "procedural": { "preset": "liquid-metal", "speed": 99.0 } }
            })],
            &ctx,
        )
        .is_err(),
        "out-of-range procedural.speed must fail"
    );
    assert!(
        apply_operations(
            &doc,
            &[json!({
                "type": "add_layer",
                "sceneId": "s1",
                "layerType": "audio",
                "properties": { "stemMix": { "drumDropoutWindows": [[2.0, 1.0]] } }
            })],
            &ctx,
        )
        .is_err(),
        "inverted drumDropoutWindows must fail"
    );
}

#[test]
fn waive_check_blocks_wildcard_on_objective_and_anti_slop_rules() {
    let doc = doc_with_scene("s1");
    let ctx = OperationContext::default();

    for code in [
        "off_beat",
        "repetitive_motion",
        "monotone_caption_layout",
        "fake_ui_mockup",
        "void_text_monologue",
        "crop_no_subject",
        "hook_readable",
        "music_stall",
        "held_static",
        "contrast",
        "out_of_bounds",
        "audio_clipping",
        "clipping",
    ] {
        for target in [json!("*"), json!("all"), json!(["L4", "*"])] {
            let err = apply_operations(
                &doc,
                &[json!({
                    "type": "waive_check",
                    "code": code,
                    "target": target,
                    "reason": "trying to silence everything"
                })],
                &ctx,
            )
            .expect_err(&format!(
                "wildcard waiver for '{code}' with target {target} must fail"
            ));
            let msg = err.to_string();
            assert!(
                msg.contains(&format!(
                    "waive_check cannot use target \"*\" for '{code}'."
                )),
                "unexpected error for {code}: {msg}"
            );
            assert!(
                msg.contains("check {fix:\"auto\"}"),
                "error should suggest check auto-fix for {code}: {msg}"
            );
        }
    }
}

#[test]
fn waive_check_allows_specific_layer_targets_and_caps_wildcard_waivers() {
    let mut doc = doc_with_scene("s1");
    let mut layer = create_layer_with_id(LayerType::Image, "L4");
    layer.name = "Hero".to_string();
    doc.scenes[0].layers.push(layer);
    let ctx = OperationContext::default();

    // Specific layer-targeted waivers remain allowed for layer-level rules.
    let targeted = apply_operations(
        &doc,
        &[
            json!({
                "type": "waive_check",
                "code": "held_static",
                "target": "L4",
                "reason": "intentional 1.2s end-card hold on L4"
            }),
            json!({
                "type": "waive_check",
                "code": "crop_no_subject",
                "target": "L4",
                "reason": "abstract texture background"
            }),
        ],
        &ctx,
    )
    .expect("specific layer waivers must succeed");
    assert_eq!(targeted.document.check_waivers.as_ref().unwrap().len(), 2);

    // Legitimate workflow waivers with target "*" succeed up to MAX_WILDCARD_WAIVERS (4).
    let with_four_wildcards = apply_operations(
        &targeted.document,
        &[
            json!({
                "type": "waive_check",
                "code": "reference",
                "target": "*",
                "reason": "person approved skipping references"
            }),
            json!({
                "type": "waive_check",
                "code": "treatments",
                "target": "*",
                "reason": "single quick cutdown"
            }),
            json!({
                "type": "waive_check",
                "code": "review",
                "target": "*",
                "reason": "already approved in person"
            }),
            json!({
                "type": "waive_check",
                "code": "needs",
                "target": "*",
                "reason": "all footage already local"
            }),
        ],
        &ctx,
    )
    .expect("4 legitimate wildcard waivers must succeed");
    assert_eq!(
        with_four_wildcards
            .document
            .check_waivers
            .as_ref()
            .unwrap()
            .len(),
        6
    );

    // Updating an existing wildcard waiver keeps count at 4 and succeeds.
    let updated = apply_operations(
        &with_four_wildcards.document,
        &[json!({
            "type": "waive_check",
            "code": "reference",
            "target": "*",
            "reason": "updated reason for skipping references"
        })],
        &ctx,
    )
    .expect("updating an existing wildcard waiver at cap must succeed");
    assert_eq!(updated.document.check_waivers.as_ref().unwrap().len(), 6);

    // Adding a 5th wildcard waiver is rejected.
    let err = apply_operations(
        &updated.document,
        &[json!({
            "type": "waive_check",
            "code": "default_font",
            "target": "*",
            "reason": "brand uses Inter"
        })],
        &ctx,
    )
    .expect_err("5th wildcard waiver must fail");
    let msg = err.to_string();
    assert!(
        msg.contains("at most 4"),
        "expected wildcard cap message, got: {msg}"
    );
}

#[test]
fn a_blast_is_told_what_stands_in_front_of_it() {
    let mut doc = doc_with_scene("s1");
    doc.scenes[0].layers = vec![
        rect_layer("a", "Blast", 0.0, 0.0, 200.0, 100.0),
        rect_layer("b", "Things", 300.0, 0.0, 200.0, 100.0),
    ];
    let ctx = OperationContext::default();
    let run = |doc: &Document, op: Value| apply_operations(doc, &[op], &ctx);
    let add = |inputs: Value| json!({"type": "add_animation", "sceneId": "s1", "layerId": "a", "id": "x", "effect": "explosion", "inputs": inputs});
    let front = |doc: &Document| match &doc.scenes[0].layers[0].animations[0] {
        kino_schema::Animation::Effect(e) => e.inputs.get("front").cloned(),
        other => panic!("{other:?}"),
    };
    let made = run(&doc, add(json!({"front": "Things"}))).expect("added");
    assert_eq!(front(&made.document).as_deref(), Some("b"));
    let open = json!({"type": "update_animation", "sceneId": "s1", "layerId": "a", "animationId": "x", "properties": {"inputs": {"front": null}}});
    let open = run(&made.document, open).expect("changed");
    assert_eq!(front(&open.document), None);
    for wrong in [json!({"front": "Nobody"}), json!({"behind": "Things"})] {
        assert!(run(&doc, add(wrong.clone())).is_err(), "{wrong}");
    }
}

#[test]
fn a_program_is_added_changed_copied_and_checked() {
    let mut doc = doc_with_scene("s1");
    doc.scenes[0].layers = vec![
        rect_layer("a", "Card", 0.0, 0.0, 200.0, 100.0),
        rect_layer("b", "Clip", 300.0, 0.0, 200.0, 100.0),
    ];
    let ctx = OperationContext::default();
    let run = |doc: &Document, op: Value| apply_operations(doc, &[op], &ctx);
    let code = "//! param heat 0..4 = 2\n//! input clip\nfn paint(uv: vec2f) -> vec4f { return clip(uv) * heat; }";
    let add = |code: &str, inputs: Value| {
        json!({"type": "add_animation", "sceneId": "s1", "layerId": "a", "id": "p", "effect": "program",
               "code": code, "inputs": inputs, "params": {"heat": 3}, "start": 1})
    };
    let effect = |doc: &Document, layer: usize| match &doc.scenes[0].layers[layer].animations[0] {
        kino_schema::Animation::Effect(e) => e.clone(),
        other => panic!("{other:?}"),
    };

    let made = run(&doc, add(code, json!({"clip": "Clip"})))
        .expect("added")
        .document;
    let added = effect(&made, 0);
    assert_eq!((added.start, added.duration), (1.0, 4.0));
    assert_eq!(added.inputs["clip"], "b");
    assert_eq!(added.to["heat"], 3.0);

    let update = |properties: Value| json!({"type": "update_animation", "sceneId": "s1", "layerId": "a", "animationId": "p", "properties": properties});
    let hotter = run(&made, update(json!({"params": {"heat": 4}})))
        .expect("changed")
        .document;
    assert_eq!(effect(&hotter, 0).to["heat"], 4.0);
    let mut ends = add(code, json!({"clip": "Clip"}));
    (ends["duration"], ends["hold"]) = (json!(1), json!(true));
    let held = run(&doc, ends).expect("added").document;
    assert!(kino_anim::runs_on(&effect(&held, 0)));
    let stops = run(&held, update(json!({"hold": false}))).expect("changed");
    assert!(!kino_anim::runs_on(&effect(&stops.document, 0)));
    let swapped = code
        .replace("* heat", "* heat * glow")
        .replace("//! input", "//! param glow 0..1 = 0.5\n//! input");
    let swapped = run(&hotter, update(json!({"code": swapped})))
        .expect("new code")
        .document;
    assert_eq!(
        effect(&swapped, 0).to["heat"],
        4.0,
        "a kept setting keeps its value"
    );
    assert_eq!(effect(&swapped, 0).to["glow"], 0.5);

    // How far away things are: only in a clip or picture, and only once `depth` measured it.
    let far = "//! param heat 0..4 = 2\nfn paint(uv: vec2f) -> vec4f { return vec4f(lamp(uv, vec3f(0.5), heat)); }";
    let refused = |doc: &Document| run(doc, add(far, json!({}))).err().map(|e| e.to_string());
    assert!(refused(&doc).is_some_and(|e| e.contains("Card is neither")));
    let mut clip = doc.clone();
    clip.scenes[0].layers[0].layer_type = LayerType::Video;
    assert!(refused(&clip).is_some_and(|e| e.contains(r#"{"op":"depth","layer":"Card"}"#)));
    let measured = json!({"from": 0, "to": 4});
    let extra = &mut clip.scenes[0].layers[0].extra;
    extra.insert("depthMap".into(), measured);
    assert_eq!(refused(&clip), None);

    let copied = run(&made, json!({"type": "duplicate_scene", "sceneId": "s1"}))
        .expect("copied")
        .document;
    let scene = copied.scenes.last().expect("a copy");
    let kino_schema::Animation::Effect(copy) = &scene.layers[0].animations[0] else {
        panic!("an effect");
    };
    assert_eq!(
        copy.inputs["clip"], scene.layers[1].id,
        "the copy reads its own scene"
    );

    let alone = run(
        &made,
        update(json!({"code": "fn paint(uv: vec2f) -> vec4f { return layer(uv); }"})),
    )
    .expect("code without the input")
    .document;
    assert!(effect(&alone, 0).inputs.is_empty());

    // Rows written in the call are kept once under their name; the project's list is what counts.
    let rows = "fn paint(uv: vec2f) -> vec4f { return vec4f(bites(0).x / f32(bites_len())); }";
    let mut op = add(rows, json!({}));
    op["data"] = json!({"bites": [[1.5, 300], [2, 420]]});
    op["params"] = json!({});
    let listed = run(&doc, op).expect("rows in the call").document;
    assert_eq!(
        listed.data_lists.as_ref().unwrap()["bites"][1],
        [2.0, 420.0]
    );
    assert_eq!(effect(&listed, 0).data["bites"], "bites");
    let set = |rows: Value| json!({"type": "set_data", "name": "storm", "rows": rows});
    let stormy = run(&listed, set(json!([4, 5])))
        .expect("a new list")
        .document;
    let stormy = run(&stormy, update(json!({"data": {"bites": "storm"}})))
        .expect("another list, the same code")
        .document;
    assert_eq!(effect(&stormy, 0).data["bites"], "storm");
    let gone = run(&stormy, set(Value::Null)).expect_err("still read");
    assert!(gone.to_string().contains("the list storm"), "{gone}");
    let plain = update(json!({"code": "fn paint(uv: vec2f) -> vec4f { return layer(uv); }"}));
    let plain = run(&stormy, plain).expect("code without the list").document;
    assert!(effect(&plain, 0).data.is_empty());
    let plain = run(&plain, set(Value::Null))
        .expect("read by nothing")
        .document;
    assert!(!plain.data_lists.unwrap().contains_key("storm"));

    let mut old = made.clone();
    if let kino_schema::Animation::Effect(e) = &mut old.scenes[0].layers[0].animations[0] {
        e.code = Some("fn paint(".into());
    }
    let rename = json!({"type": "update_layer", "sceneId": "s1", "layerId": "b", "properties": {"name": "Shot"}});
    run(&old, rename).expect("an old broken program does not block other edits");

    let mut back = add(code, json!({"clip": "Card"}));
    back["layerId"] = json!("b");
    for (op, words) in [
        (back, "itself drawn from"),
        (add(code, json!({})), "reads `clip`"),
        (add(code, json!({"clip": "Nope"})), "no layer \"Nope\""),
        (
            add(
                "fn paint(uv: vec2f) -> vec4f { return clip(uv); }",
                json!({"clip": "Clip"}),
            ),
            "the line `//! input clip`",
        ),
        (
            add(
                "fn paint(uv: vec2f) -> vec4f {\n return wrong;\n}",
                json!({}),
            ),
            "line 2",
        ),
        (update(json!({"code": "fn paint("})), "line 1"),
        (
            add(
                "//! dots letters\n//! param heat 0..4 = 2\nfn scatter(d: Dot) -> Dot { return d; }",
                json!({}),
            ),
            "Card is not text",
        ),
        (
            add(
                "//! param heat 0..4 = 2\nfn paint(uv: vec2f) -> vec4f { return vec4f(layer_word(0).half, heat, 1.0); }",
                json!({}),
            ),
            "`layer_word` is the box of one word of a text layer, and Card is not text",
        ),
        (
            json!({"type": "delete_layer", "sceneId": "s1", "layerId": "b"}),
            "not in this scene",
        ),
    ] {
        let error = run(&made, op).expect_err("refused").to_string();
        assert!(error.contains(words), "{error}");
    }
}

#[test]
fn a_piece_of_code_is_shared_by_programs_and_changing_it_changes_them_all() {
    let scene = |id: &str, ids: [&str; 2]| {
        json!({
            "id": id, "name": id, "width": 640, "height": 360, "duration": 4,
            "background": "#000000",
            "layers": ids.map(|l| json!({ "id": l, "name": l, "type": "text", "text": "Hi",
                "x": 0, "y": 0, "width": 100, "height": 100 }))
        })
    };
    let project = |id: &str, ids| {
        let doc = json!({ "version": 6, "id": id, "name": id, "scenes": [scene("main", ids)] });
        kino_schema::parse_document_value(doc).unwrap()
    };
    let run = |doc: &Document, ops: Value| {
        let ops = ops.as_array().unwrap().clone();
        apply_operations(doc, &ops, &OperationContext::default())
            .map(|applied| applied.document)
            .map_err(|e| e.to_string())
    };
    let set = |code: Value| json!({ "type": "set_code", "name": "ink", "code": code });
    let paint = "//! use ink\nfn paint(uv: vec2f) -> vec4f { return ink(uv); }";
    let add = |layer: &str, code: &str| {
        json!({ "type": "add_animation", "sceneId": "main", "layerId": layer,
            "effect": "program", "code": code })
    };
    let ink = "//! param wet 0..1 = 0.5\nfn ink(uv: vec2f) -> vec4f { return vec4f(wet); }";
    let doc = project("a", ["one", "two"]);

    let refused = run(&doc, json!([add("one", paint)])).unwrap_err();
    assert!(refused.contains("no piece of code named ink"), "{refused}");
    let made = run(
        &doc,
        json!([set(json!(ink)), add("one", paint), add("two", paint)]),
    )
    .unwrap();
    let effect = |doc: &Document, layer: usize| match &doc.scenes[0].layers[layer].animations[0] {
        kino_schema::Animation::Effect(effect) => effect.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(
        kino_program::own_code(effect(&made, 0).code.as_deref().unwrap()),
        paint
    );
    assert_eq!(effect(&made, 0).to["wet"], json!(0.5));

    // A piece may move dots, though only a program with `step` gives them a speed.
    run(
        &doc,
        json!([{ "type": "set_code", "name": "fall",
        "code": "fn fall(d: Dot) -> Dot { var e = d; e.vel.y += dt; return e; }" }]),
    )
    .unwrap();

    // New code reaches both, with its new setting; a mistake in it changes nothing.
    let wetter = ink.replace("vec4f(wet)", "vec4f(wet * deep)");
    let wetter = format!("//! param deep 0..2 = 1.5\n{wetter}");
    let changed = run(&made, json!([set(json!(wetter))])).unwrap();
    for layer in [0, 1] {
        assert!(effect(&changed, layer).code.unwrap().contains("wet * deep"));
        assert_eq!(effect(&changed, layer).to["deep"], json!(1.5));
    }
    assert!(crate::rewritten(&made, &changed)[0].contains("one, two"));
    let broken = run(&made, json!([set(json!(ink.replace("wet)", "wett)")))])).unwrap_err();
    assert!(
        broken.contains("piece ink, line 2") && broken.contains("one"),
        "{broken}"
    );
    let gone = run(&made, json!([set(Value::Null)])).unwrap_err();
    assert!(gone.contains("still used by one, two"), "{gone}");

    // Copied into a project whose own `ink` is other code, each keeps the look it had.
    let other = project("b", ["three", "four"]);
    let other = run(&other, json!([set(json!(wetter)), add("three", paint)])).unwrap();
    let copied = crate::clipboard::copy_layers(&made, "main", &["one".to_string()]).unwrap();
    let mut both = crate::clipboard::paste_layers(&other, "main", &copied, None, None)
        .unwrap()
        .document;
    crate::settle(&mut both);
    let names: Vec<&String> = both.code_pieces.as_ref().unwrap().keys().collect();
    assert_eq!(names, ["ink", "ink2"]);
    let codes: Vec<String> = both.scenes[0]
        .layers
        .iter()
        .filter(|l| !l.animations.is_empty())
        .map(|l| match &l.animations[0] {
            kino_schema::Animation::Effect(e) => e.code.clone().unwrap(),
            _ => String::new(),
        })
        .collect();
    assert!(
        codes
            .iter()
            .any(|c| c.contains("//! use ink2") && !c.contains("deep"))
    );
    assert!(
        codes
            .iter()
            .any(|c| c.contains("//! use ink\n") && c.contains("deep"))
    );

    // A piece that is the same in both projects still brings the other piece it was written with.
    let brush = json!({ "type": "set_code", "name": "brush",
        "code": "//! use ink\nfn brush(uv: vec2f) -> vec4f { return ink(uv); }" });
    let stroke = "//! use brush\nfn paint(uv: vec2f) -> vec4f { return brush(uv); }";
    let from = run(&made, json!([brush, add("one", stroke)])).unwrap();
    let to = run(&other, json!([brush, add("four", stroke)])).unwrap();
    let copied = crate::clipboard::copy_layers(&from, "main", &["one".to_string()]).unwrap();
    let mut both = crate::clipboard::paste_layers(&to, "main", &copied, None, None)
        .unwrap()
        .document;
    crate::settle(&mut both);
    let text = serde_json::to_string(&both.scenes[0].layers).unwrap();
    assert!(text.contains("use brush2") && text.contains("//! piece ink2"));
    let pasted = (both.scenes[0].layers.iter()).find(|l| l.animations.len() == 2);
    let pasted = serde_json::to_string(pasted.unwrap()).unwrap();
    assert!(!pasted.contains("deep"), "{pasted}");

    // Undoing the change of a piece also reaches a program that was added after it.
    let later = run(&changed, json!([add("two", paint)])).unwrap();
    let undone = crate::merge_documents(&changed, &made, &later).unwrap();
    let undone = serde_json::to_string(&undone.document).unwrap();
    assert!(!undone.contains("wet * deep"), "{undone}");
}

#[test]
fn a_layer_stands_on_one_beside_it_and_its_copy_on_the_copy_of_that() {
    let mut doc = doc_with_scene("s1");
    doc.scenes[0].layers = vec![
        rect_layer("ground", "Floor", 0.0, 500.0, 1280.0, 200.0),
        rect_layer("figure", "Runner", 100.0, 300.0, 80.0, 200.0),
    ];
    doc.scenes.push(create_scene_with_id("s2"));
    let stand = |doc: &Document, stand: Value| {
        let op = json!({ "type": "update_layer", "sceneId": "s1", "layerId": "figure", "properties": { "stand": stand } });
        apply_operations(doc, &[op], &OperationContext::default())
    };
    let doc = stand(&doc, json!("Floor")).expect("by name").document;
    let doc = stand(&doc, json!({ "mirror": 0.4 }))
        .expect("a part")
        .document;
    let set = doc.scenes[0].layers[1].stand.clone().expect("stands");
    assert_eq!((set.on.as_str(), set.mirror), ("ground", 0.4));
    assert!(stand(&doc, json!("figure")).is_err(), "not on itself");
    assert!(stand(&doc, json!("nothing")).is_err());

    let both = copy_layers(&doc, "s1", &["ground".to_string(), "figure".to_string()]);
    let pasted = paste_layers(&doc, "s2", &both.expect("copied"), None, None).expect("pasted");
    let copies = &pasted.document.scenes[1].layers;
    let on = copies[1]
        .stand
        .as_ref()
        .expect("the copy stands")
        .on
        .clone();
    assert_eq!(on, copies[0].id);
}

#[test]
fn a_doodle_is_drawn_as_a_line_that_shows_and_each_kind_has_its_own_shape() {
    let mut doc = doc_with_scene("s1");
    doc.scenes[0].background = Paint::solid("#101014");
    let draw = |properties: Value| {
        let op = json!({ "type": "add_layer", "sceneId": "s1", "layerType": "path",
            "properties": properties });
        apply_operations(&doc, &[op], &OperationContext::default())
            .map(|made| made.document.scenes[0].layers.last().unwrap().clone())
    };
    let star = draw(json!({ "doodle": "star" })).unwrap();
    assert!(star.stroke_width >= 4.0 && !star.fill_enabled);
    let line = serde_json::to_value(&star).unwrap()["stroke"].clone();
    assert_eq!(line, "#FFFFFF", "it shows on a dark background");
    let shape = |kind: &str, seed: u32| {
        let made = draw(json!({ "doodle": { "kind": kind, "seed": seed } })).unwrap();
        serde_json::to_value(&made).unwrap()["path"].to_string()
    };
    let kinds = ["circle", "star", "sparkle", "burst", "scribble", "spiral"];
    let shapes: std::collections::BTreeSet<String> = kinds.iter().map(|k| shape(k, 0)).collect();
    assert_eq!(shapes.len(), kinds.len());
    assert_eq!(shape("star", 3), shape("star", 3));
    assert_ne!(shape("star", 3), shape("star", 4));
    // A circle bends between its points: the middle of each piece is as far out as its ends.
    let ring = draw(json!({ "doodle": "circle", "width": 200, "height": 200 })).unwrap();
    let path = serde_json::to_value(&ring).unwrap()["path"].clone();
    for contour in kino_geom::parse_path(path.as_str().unwrap()).unwrap() {
        let mut from = contour.start;
        for piece in &contour.segments {
            let mid = |i: usize| (from[i] + 3.0 * (piece.c1[i] + piece.c2[i]) + piece.end[i]) / 8.0;
            let out = (mid(0) - 100.0).hypot(mid(1) - 100.0);
            assert!((out - 92.0).abs() < 1.2, "{out}");
            from = piece.end;
        }
    }
    let refused = draw(json!({ "doodle": { "kind": "star", "poses": 3 } })).unwrap_err();
    assert!(refused.to_string().contains("doodle has no poses"));
}

#[test]
fn a_fade_out_is_named_for_the_way_it_goes() {
    let mut doc = doc_with_scene("s1");
    doc.scenes[0].layers = vec![rect_layer("box", "Box", 0.0, 0.0, 80.0, 80.0)];
    let op = json!({ "type": "add_animation", "sceneId": "s1", "layerId": "box",
        "preset": "preset-fade", "mode": "out", "start": 1.0, "duration": 0.3 });
    let made = apply_operations(&doc, &[op], &OperationContext::default()).unwrap();
    let named = serde_json::to_value(&made.document.scenes[0].layers[0].animations).unwrap();
    assert_eq!(named[0]["name"], "Fade Out");
}

#[test]
fn a_layer_op_without_a_layer_names_the_ones_there_are() {
    let mut doc = create_document();
    let mut title = create_layer_with_id(LayerType::Text, "t1");
    title.name = "Title".into();
    doc.scenes[0].layers = vec![title];
    let op = json!({
        "type": "update_layer",
        "sceneId": doc.scenes[0].id,
        "properties": { "opacity": 0.5 },
    });
    let refused = apply_operations(&doc, &[op], &OperationContext::default());
    let why = refused.expect_err("no layer named").to_string();
    assert!(
        why.contains("update_layer does not say which layer") && why.contains("\"Title\""),
        "{why}"
    );
}
