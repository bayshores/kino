//! GPU integration tests, `kino-quality` pixel bridge verification, visual PNG captures,
//! and `--release` 1080p FPS benchmarks for `kino-render-gpu`.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::time::Instant;

use kino_quality::pixels::{FrameProvider, RenderFrameRequest};
use kino_quality::{CheckContext, CheckOptions, check_scene};
use kino_schema::{
    Animation, Document, EasingSpec, EffectAnimation, Gradient, GradientStop, GradientType, Layer,
    LayerType, Paint, Shadow, create_document, create_layer_with_id, create_scene_with_id,
};
use kino_text::FontRegistrationMetadata;
use serde_json::{Value, json};

use crate::compositor::{DitherMode, GpuCompositor, RenderFrameOptions};
use crate::lut::CubeLut;
use crate::quality_bridge::GpuFrameProvider;
use crate::raster_cache::RasterCache;

/// Test frames go to the system temp folder: three fixed file names, overwritten on every run.
fn capture_dir() -> PathBuf {
    std::env::temp_dir().join("kino-render-gpu-tests")
}

fn register_system_font(comp: &mut GpuCompositor) -> Option<String> {
    let candidates = [
        "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/System/Library/Fonts/SFNS.ttf",
    ];
    for path in candidates {
        if Path::new(path).exists() {
            let meta = FontRegistrationMetadata {
                family: Some("KinoTestSans".to_string()),
                weight: Some(700.0),
                ..FontRegistrationMetadata::default()
            };
            if comp.fonts_mut().register_file(path, meta).is_ok() {
                return Some("KinoTestSans".to_string());
            }
        }
    }
    None
}

fn save_rgba_png(filename: &str, width: u32, height: u32, rgba: &[u8]) -> PathBuf {
    let dir = capture_dir();
    fs::create_dir_all(&dir).expect("create the test frame folder");
    let path = dir.join(filename);
    let file = File::create(&path).expect("create png file");
    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("write png header");
    writer.write_image_data(rgba).expect("write png data");
    path
}

fn linear_grad(angle: f64, stops: &[(&str, f64)]) -> Paint {
    Paint::Gradient(Gradient {
        kind: GradientType::Linear,
        angle,
        stops: stops
            .iter()
            .map(|(color, offset)| GradientStop {
                id: None,
                offset: *offset,
                color: (*color).to_string(),
                extra: BTreeMap::new(),
            })
            .collect(),
        extra: BTreeMap::new(),
    })
}

fn radial_grad(stops: &[(&str, f64)]) -> Paint {
    Paint::Gradient(Gradient {
        kind: GradientType::Radial,
        angle: 0.0,
        stops: stops
            .iter()
            .map(|(color, offset)| GradientStop {
                id: None,
                offset: *offset,
                color: (*color).to_string(),
                extra: BTreeMap::new(),
            })
            .collect(),
        extra: BTreeMap::new(),
    })
}

fn make_effect(id: &str, effect: &str, params: &[(&str, Value)]) -> Animation {
    let mut to = BTreeMap::new();
    for (k, v) in params {
        to.insert((*k).to_string(), v.clone());
    }
    Animation::Effect(EffectAnimation {
        id: id.to_string(),
        name: effect.to_string(),
        effect: effect.to_string(),
        start: 0.0,
        duration: 4.0,
        easing: EasingSpec::Named("linear".to_string()),
        intensity: None,
        from: Some(to.clone()),
        to,
        code: None,
        inputs: BTreeMap::new(),
        data: BTreeMap::new(),
        models: BTreeMap::new(),
        keep_still: None,
        behavior: None,
        peak: None,
        return_duration: None,
        enabled: Some(true),
        extra: BTreeMap::new(),
    })
}

fn doc_with_scene(scene: kino_schema::Scene) -> Document {
    let mut doc = create_document();
    doc.scenes = vec![scene];
    doc
}

fn build_shapes_gradients_doc(width: f64, height: f64) -> Document {
    let mut scene = create_scene_with_id("scene-shapes");
    scene.width = width;
    scene.height = height;
    scene.duration = 4.0;
    scene.background = linear_grad(
        135.0,
        &[("#0b1020", 0.0), ("#1e293b", 0.5), ("#312e81", 1.0)],
    );

    let sx = width / 960.0;
    let sy = height / 540.0;

    let mut card = create_layer_with_id(LayerType::Rectangle, "card-grad");
    card.x = 70.0 * sx;
    card.y = 80.0 * sy;
    card.width = 360.0 * sx;
    card.height = 360.0 * sy;
    card.radius = 36.0 * sx;
    card.fill = linear_grad(
        45.0,
        &[("#f97316", 0.0), ("#ec4899", 0.55), ("#6366f1", 1.0)],
    );
    card.stroke = Paint::solid("#f8fafc");
    card.stroke_width = 4.0 * sx;
    card.shadow = Some(Shadow {
        color: "#020617".to_string(),
        x: 0.0,
        y: 16.0 * sy,
        blur: 28.0 * sx,
        extra: BTreeMap::new(),
    });

    let mut star = create_layer_with_id(LayerType::Star, "star-cyan");
    star.x = 470.0 * sx;
    star.y = 90.0 * sy;
    star.width = 300.0 * sx;
    star.height = 300.0 * sy;
    star.spikes = 6.0;
    star.star_thickness = 0.48;
    star.fill = linear_grad(
        90.0,
        &[("#38bdf8", 0.0), ("#22d3ee", 0.5), ("#10b981", 1.0)],
    );
    star.stroke = Paint::solid("#e0f2fe");
    star.stroke_width = 3.0 * sx;

    let mut orb_screen = create_layer_with_id(LayerType::Ellipse, "orb-screen");
    orb_screen.x = 340.0 * sx;
    orb_screen.y = 160.0 * sy;
    orb_screen.width = 260.0 * sx;
    orb_screen.height = 260.0 * sy;
    orb_screen.fill = radial_grad(&[("#fde047", 0.0), ("#f43f5e", 0.7), ("#4c1d95", 1.0)]);
    orb_screen.blend_mode = "screen".to_string();
    orb_screen.opacity = 0.85;

    let mut disc_mul = create_layer_with_id(LayerType::Ellipse, "disc-multiply");
    disc_mul.x = 640.0 * sx;
    disc_mul.y = 220.0 * sy;
    disc_mul.width = 230.0 * sx;
    disc_mul.height = 230.0 * sy;
    disc_mul.fill = Paint::solid("#a855f7");
    disc_mul.blend_mode = "multiply".to_string();
    disc_mul.opacity = 0.85;

    scene.layers = vec![card, star, orb_screen, disc_mul];
    doc_with_scene(scene)
}

fn build_text_tilt_glow_doc(width: f64, height: f64, font_family: &str) -> Document {
    let mut scene = create_scene_with_id("scene-tilt-glow");
    scene.width = width;
    scene.height = height;
    scene.duration = 4.0;
    scene.background = linear_grad(
        160.0,
        &[("#050814", 0.0), ("#0f172a", 0.6), ("#172554", 1.0)],
    );

    let sx = width / 960.0;
    let sy = height / 540.0;

    let mut blur_pill = create_layer_with_id(LayerType::Ellipse, "blur-accent");
    blur_pill.x = 580.0 * sx;
    blur_pill.y = 40.0 * sy;
    blur_pill.width = 300.0 * sx;
    blur_pill.height = 300.0 * sy;
    blur_pill.fill = radial_grad(&[("#38bdf8", 0.0), ("#1d4ed8", 1.0)]);
    blur_pill.blur = 10.0 * sx;
    blur_pill.opacity = 0.75;

    let mut tilted = create_layer_with_id(LayerType::Rectangle, "tilted-card");
    tilted.x = 120.0 * sx;
    tilted.y = 90.0 * sy;
    tilted.width = 720.0 * sx;
    tilted.height = 340.0 * sy;
    tilted.radius = 28.0 * sx;
    tilted.rotate_x = Some(16.0);
    tilted.rotate_y = Some(-20.0);
    tilted.perspective = Some(800.0 * sx);
    tilted.fill = linear_grad(
        35.0,
        &[("#1e293b", 0.0), ("#0ea5e9", 0.55), ("#6366f1", 1.0)],
    );
    tilted.stroke = Paint::solid("#7dd3fc");
    tilted.stroke_width = 4.0 * sx;
    tilted.animations.push(make_effect(
        "fx-glow",
        "glow",
        &[
            ("strength", json!(1.4)),
            ("radius", json!(18.0)),
            ("threshold", json!(0.25)),
            ("color", json!("#38bdf8")),
            ("colorMix", json!(0.35)),
        ],
    ));

    let mut title = create_layer_with_id(LayerType::Text, "hero-title");
    title.x = 150.0 * sx;
    title.y = 165.0 * sy;
    title.width = 660.0 * sx;
    title.height = 120.0 * sy;
    title.text = "KINO GPU".to_string();
    title.font_family = font_family.to_string();
    title.font_size = 92.0 * sx;
    title.font_weight = 700.0;
    title.fill = Paint::solid("#f8fafc");

    let mut subtitle = create_layer_with_id(LayerType::Text, "hero-sub");
    subtitle.x = 155.0 * sx;
    subtitle.y = 290.0 * sy;
    subtitle.width = 650.0 * sx;
    subtitle.height = 70.0 * sy;
    subtitle.text = "METAL 3D TILT + GLOW".to_string();
    subtitle.font_family = font_family.to_string();
    subtitle.font_size = 38.0 * sx;
    subtitle.font_weight = 700.0;
    subtitle.fill = Paint::solid("#fde047");

    scene.layers = vec![blur_pill, tilted, title, subtitle];
    doc_with_scene(scene)
}

fn build_lut_effects_doc(width: f64, height: f64, font_family: &str, with_lut: bool) -> Document {
    let mut scene = create_scene_with_id("scene-lut-fx");
    scene.width = width;
    scene.height = height;
    scene.duration = 4.0;
    scene.background = linear_grad(120.0, &[("#18181b", 0.0), ("#27272a", 1.0)]);

    let sx = width / 960.0;
    let sy = height / 540.0;

    let swatches = [
        ("swatch-red", 60.0, "#ef4444", "#f97316"),
        ("swatch-green", 280.0, "#22c55e", "#14b8a6"),
        ("swatch-blue", 500.0, "#3b82f6", "#8b5cf6"),
        ("swatch-gold", 720.0, "#eab308", "#f43f5e"),
    ];
    let mut layers: Vec<Layer> = swatches
        .iter()
        .map(|(id, x, c0, c1)| {
            let mut r = create_layer_with_id(LayerType::Rectangle, *id);
            r.x = *x * sx;
            r.y = 140.0 * sy;
            r.width = 180.0 * sx;
            r.height = 290.0 * sy;
            r.radius = 22.0 * sx;
            r.rotate_y = Some(12.0);
            r.perspective = Some(900.0 * sx);
            r.fill = linear_grad(180.0, &[(c0, 0.0), (c1, 1.0)]);
            if with_lut {
                r.animations.push(make_effect(
                    &format!("fx-lut-{id}"),
                    "lut",
                    &[("lut", json!("cinematic-warm")), ("strength", json!(0.95))],
                ));
                r.animations.push(make_effect(
                    &format!("fx-vig-{id}"),
                    "vignette",
                    &[("amount", json!(0.35)), ("softness", json!(0.5))],
                ));
            }
            r
        })
        .collect();

    let mut heading = create_layer_with_id(LayerType::Text, "lut-heading");
    heading.x = 60.0 * sx;
    heading.y = 48.0 * sy;
    heading.width = 840.0 * sx;
    heading.height = 70.0 * sy;
    heading.text = "3D LUT + EFFECTS".to_string();
    heading.font_family = font_family.to_string();
    heading.font_size = 54.0 * sx;
    heading.font_weight = 700.0;
    heading.fill = Paint::solid("#f8fafc");
    layers.push(heading);

    scene.layers = layers;
    doc_with_scene(scene)
}

fn pixel_at(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * width + x) * 4) as usize;
    [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
}

fn mean_rgb_diff(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let mut sum = 0.0;
    let pixels = (a.len() / 4).max(1);
    for (pa, pb) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0.iter()) {
        sum += (f64::from(pa[0]) - f64::from(pb[0])).abs()
            + (f64::from(pa[1]) - f64::from(pb[1])).abs()
            + (f64::from(pa[2]) - f64::from(pb[2])).abs();
    }
    sum / (pixels as f64 * 3.0)
}

fn assert_non_degenerate_frame(rgba: &[u8], width: u32, height: u32) {
    assert_eq!(rgba.len(), (width * height * 4) as usize);
    let mut min_luma = 255u8;
    let mut max_luma = 0u8;
    let mut opaque_count = 0usize;
    for px in rgba.as_chunks::<4>().0 {
        let luma =
            ((u16::from(px[0]) * 54 + u16::from(px[1]) * 183 + u16::from(px[2]) * 19) >> 8) as u8;
        min_luma = min_luma.min(luma);
        max_luma = max_luma.max(luma);
        if px[3] > 200 {
            opaque_count += 1;
        }
    }
    assert!(
        opaque_count > (width * height) as usize / 2,
        "frame mostly transparent"
    );
    assert!(
        max_luma.saturating_sub(min_luma) >= 40,
        "frame has flat contrast (min={min_luma}, max={max_luma})"
    );
}

#[test]
fn test_gpu_shapes_gradients_and_blending() {
    let mut comp = GpuCompositor::new().expect("init GPU compositor");
    let doc = build_shapes_gradients_doc(960.0, 540.0);
    let opts = RenderFrameOptions {
        dither: DitherMode::Ordered,
        ..RenderFrameOptions::default()
    };
    let rgba = comp
        .render_frame_rgba(&doc, "scene-shapes", 0.5, &opts, None)
        .expect("render shapes/gradients frame");

    assert_non_degenerate_frame(&rgba, 960, 540);
    let bg_px = pixel_at(&rgba, 960, 10, 10);
    let card_px = pixel_at(&rgba, 960, 200, 200);
    let star_px = pixel_at(&rgba, 960, 620, 220);
    assert_ne!(bg_px, card_px, "card should differ from background");
    assert_ne!(bg_px, star_px, "star should differ from background");
    assert!(
        card_px[0] > 100,
        "sunset gradient card should have warm red channel: {card_px:?}"
    );

    let out = save_rgba_png("shapes_gradients.png", 960, 540, &rgba);
    assert!(out.exists());
}

#[test]
fn a_wide_blur_is_as_wide_as_the_layer_asks() {
    let mut comp = GpuCompositor::new().expect("init GPU compositor");
    for sigma in [6.0, 24.0, 60.0] {
        // One edge in the middle of the frame, the others far outside it.
        let mut scene = create_scene_with_id("scene-soft");
        (scene.width, scene.height, scene.duration) = (640.0, 16.0, 1.0);
        scene.background = Paint::solid("#000000");
        let mut wall = create_layer_with_id(LayerType::Rectangle, "wall");
        (wall.x, wall.y, wall.width, wall.height) = (-1000.0, -1000.0, 1320.0, 2016.0);
        wall.fill = Paint::solid("#ffffff");
        wall.blur = sigma;
        scene.layers = vec![wall];
        let opts = RenderFrameOptions::default();
        let frame = comp
            .render_frame_rgba(&doc_with_scene(scene), "scene-soft", 0.0, &opts, None)
            .expect("a frame");
        // One sigma to either side of the edge a Gaussian is at 84% and at 16%.
        let row = |x: usize| frame[(8 * 640 + x) * 4];
        let between = (0..640).filter(|x| (41..=214).contains(&row(*x))).count() as f64;
        assert!(
            (between - 2.0 * sigma).abs() < 0.12 * sigma + 2.0,
            "blur {sigma}: {between} px"
        );
    }
}

/// Every picture of a film whose shots meet at 0.5 s, while a bar crosses the lower part of both.
fn pictures_around_a_cut(shots: Vec<kino_schema::Layer>) -> Vec<(f64, Vec<u8>)> {
    let mut scene = create_scene_with_id("cut");
    scene.width = 320.0;
    scene.height = 40.0;
    scene.duration = 1.0;
    let mut bar = create_layer_with_id(LayerType::Rectangle, "bar");
    [bar.x, bar.y, bar.width, bar.height] = [0.0, 20.0, 20.0, 20.0];
    bar.fill = Paint::solid("#ffffff");
    bar.animations = vec![
        serde_json::from_value(json!({ "kind": "custom", "id": "mv", "name": "mv",
            "start": 0.0, "duration": 1.0, "easing": "linear",
            "from": { "x": -300.0 }, "to": { "x": 600.0 } }))
        .expect("a move"),
    ];
    scene.layers = shots;
    scene.layers.push(bar);
    let doc = doc_with_scene(scene);
    let mut comp = GpuCompositor::new().expect("init GPU compositor");
    let mut out = Vec::new();
    for samples in [0, 8] {
        let blurred = RenderFrameOptions {
            shutter_angle: Some(180.0),
            shutter_samples: samples,
            ..RenderFrameOptions::default()
        };
        for frame in 12..19 {
            let t = f64::from(frame) / 30.0;
            let picture = comp.render_frame_rgba(&doc, "cut", t, &blurred, None);
            out.push((t, picture.expect("a picture")));
        }
    }
    out
}

#[test]
fn an_open_shutter_never_mixes_two_shots_at_a_cut() {
    let shot = |id: &str, fill: &str, step: serde_json::Value| {
        let mut layer = create_layer_with_id(LayerType::Rectangle, id);
        [layer.x, layer.y, layer.width, layer.height] = [0.0, 0.0, 320.0, 40.0];
        layer.fill = Paint::solid(fill);
        layer.animations = vec![serde_json::from_value(step).expect("a step")];
        layer
    };
    let turn = |kind: &str| json!({ "kind": kind, "id": kind, "name": kind, "start": 0.5 });
    let jump = json!({ "kind": "custom", "id": "j", "name": "j", "start": 0.0, "duration": 1.0,
        "easing": "steps", "intensity": 2, "from": { "x": 0.0 }, "to": { "x": 640.0 } });
    let films = [
        // One layer ends and the next begins; one layer jumps away from in front of the other.
        vec![
            shot("red", "#ff0000", turn("hide")),
            shot("blue", "#0000ff", turn("show")),
        ],
        vec![
            shot(
                "blue",
                "#0000ff",
                json!({ "kind": "show", "id": "s", "name": "s", "start": 0.0 }),
            ),
            shot("red", "#ff0000", jump),
        ],
    ];
    for film in films {
        for (t, picture) in pictures_around_a_cut(film) {
            let want = if t < 0.499 { [255, 0, 0] } else { [0, 0, 255] };
            for x in 0..320 {
                let px = pixel_at(&picture, 320, x, 10);
                assert_eq!(px[..3], want, "at {t} s, x {x}");
            }
            // What moves in the same frame is still blurred.
            let soft = (0..320)
                .filter(|x| (30..225).contains(&pixel_at(&picture, 320, *x, 30)[1]))
                .count();
            assert!(soft >= 8, "at {t} s the bar has {soft} half-lit pixels");
        }
    }
}

#[test]
fn test_gpu_motion_blur_smears_only_a_moving_frame() {
    // A white bar crosses 300 px in 0.25 s (40 px a frame at 30 fps), then stands still.
    let mut scene = create_scene_with_id("scene-blur");
    scene.width = 320.0;
    scene.height = 40.0;
    scene.duration = 1.0;
    scene.background = Paint::solid("#000000");
    let mut bar = create_layer_with_id(LayerType::Rectangle, "bar");
    bar.y = 0.0;
    bar.width = 20.0;
    bar.height = 40.0;
    bar.fill = Paint::solid("#ffffff");
    bar.animations.push(
        serde_json::from_value::<Animation>(json!({ "kind": "custom", "id": "mv", "name": "mv",
            "start": 0.0, "duration": 0.25, "easing": "linear",
            "from": { "x": 0.0 }, "to": { "x": 300.0 } }))
        .expect("move"),
    );
    scene.layers = vec![bar];
    let doc = doc_with_scene(scene);
    let mut comp = GpuCompositor::new().expect("init GPU compositor");
    let blurred = RenderFrameOptions {
        shutter_angle: Some(180.0),
        shutter_samples: 0,
        ..RenderFrameOptions::default()
    };
    let grays = |rgba: &[u8]| {
        rgba.as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[0] > 20 && px[0] < 235)
            .count()
    };
    let mut frame = |t: f64, opts: &RenderFrameOptions| {
        comp.render_frame_rgba(&doc, "scene-blur", t, opts, None)
            .expect("render blur frame")
    };
    let sharp_moving = frame(0.125, &RenderFrameOptions::default());
    let blurred_moving = frame(0.125, &blurred);
    // Half a frame of shutter spreads the bar's two edges over about 20 px each.
    assert!(grays(&sharp_moving) <= 2 * 40, "{}", grays(&sharp_moving));
    assert!(
        grays(&blurred_moving) >= 20 * 40,
        "{}",
        grays(&blurred_moving)
    );
    // A frame where nothing moves is drawn once: the same pixels as without blur.
    assert_eq!(
        frame(0.5, &blurred),
        frame(0.5, &RenderFrameOptions::default())
    );
}

#[test]
fn what_one_frame_draws_stays_for_the_next_and_equal_layers_share_it() {
    let mut comp = GpuCompositor::new().expect("init GPU compositor");
    // Room for one panel of 1 MB; the frame needs three, one of them twice.
    *comp.raster_cache_mut() = RasterCache::new(16, 1024 * 1024);
    let panels = |fills: &[&str]| {
        let mut scene = create_scene_with_id("panels");
        (scene.width, scene.height, scene.duration) = (512.0, 512.0, 1.0);
        scene.layers = fills
            .iter()
            .enumerate()
            .map(|(i, fill)| {
                let mut panel = create_layer_with_id(LayerType::Rectangle, format!("p{i}"));
                (panel.width, panel.height) = (500.0, 500.0);
                panel.fill = Paint::solid(*fill);
                panel
            })
            .collect();
        doc_with_scene(scene)
    };
    let mut drawn = |doc: &Document| {
        let opts = RenderFrameOptions::default();
        comp.render_frame_rgba(doc, "panels", 0.5, &opts, None)
            .expect("draws");
        (comp.raster_cache().misses, comp.raster_cache().len())
    };
    let place = panels(&["#ff0000", "#00ff00", "#0000ff", "#ff0000"]);
    assert_eq!(drawn(&place), (3, 3));
    assert_eq!(drawn(&place), (3, 3));
    // The next place: what is no longer drawn goes, down to the limit.
    let next = panels(&["#ffffff"]);
    assert_eq!(drawn(&next), (4, 4));
    drawn(&next);
    assert_eq!(drawn(&panels(&["#000000"])), (5, 2));
}

#[test]
fn a_layer_off_the_canvas_is_drawn_only_while_its_shadow_reaches_in() {
    let mut comp = GpuCompositor::new().expect("init GPU compositor");
    let mut at = |x: f64| {
        let mut scene = create_scene_with_id("edge");
        (scene.width, scene.height, scene.duration) = (200.0, 200.0, 1.0);
        scene.background = Paint::solid("#ffffff");
        let mut card = create_layer_with_id(LayerType::Rectangle, "card");
        (card.x, card.y, card.width, card.height) = (x, 50.0, 100.0, 100.0);
        card.fill = Paint::solid("#000000");
        card.shadow = serde_json::from_value(json!({
            "color": "#000000", "x": -20.0, "y": 0.0, "blur": 10.0 }))
        .expect("a shadow");
        scene.layers = vec![card];
        let opts = RenderFrameOptions::default();
        let before = comp.raster_cache().misses + comp.raster_cache().hits;
        let picture = comp
            .render_frame_rgba(&doc_with_scene(scene), "edge", 0.5, &opts, None)
            .expect("draws");
        let drawn = comp.raster_cache().misses + comp.raster_cache().hits - before;
        (drawn, picture.iter().any(|v| *v < 250))
    };
    // Its box is past the right edge, its shadow is not.
    assert_eq!(at(210.0), (1, true));
    assert_eq!(at(260.0), (0, false));
    assert_eq!(at(-400.0), (0, false));
}

#[test]
fn test_gpu_shape_modifiers_change_the_outline() {
    // A square with round corners leaves its corner empty; an offset grows it past its box.
    let draw = |props: &[(&str, Value)]| {
        let mut scene = create_scene_with_id("scene-mods");
        scene.width = 200.0;
        scene.height = 200.0;
        scene.background = Paint::solid("#000000");
        let mut square = create_layer_with_id(LayerType::Rectangle, "square");
        square.x = 50.0;
        square.y = 50.0;
        square.width = 100.0;
        square.height = 100.0;
        square.fill = Paint::solid("#ffffff");
        for (key, value) in props {
            square.extra.insert((*key).to_string(), value.clone());
        }
        scene.layers = vec![square];
        let mut comp = GpuCompositor::new().expect("init GPU compositor");
        comp.render_frame_rgba(
            &doc_with_scene(scene),
            "scene-mods",
            0.0,
            &RenderFrameOptions::default(),
            None,
        )
        .expect("render modifiers frame")
    };
    let plain = draw(&[]);
    let rounded = draw(&[("roundCorners", json!(45))]);
    let grown = draw(&[("offsetAmount", json!(20))]);
    assert!(
        pixel_at(&plain, 200, 53, 53)[0] > 200,
        "the plain corner is filled"
    );
    assert!(
        pixel_at(&rounded, 200, 53, 53)[0] < 60,
        "round corners leave the corner empty"
    );
    assert!(
        pixel_at(&rounded, 200, 100, 100)[0] > 200,
        "the middle stays filled"
    );
    assert!(
        pixel_at(&plain, 200, 40, 100)[0] < 60,
        "nothing outside the plain square"
    );
    assert!(
        pixel_at(&grown, 200, 40, 100)[0] > 200,
        "an offset grows past the box"
    );
}

#[test]
fn test_gpu_text_3d_tilt_and_glow() {
    let mut comp = GpuCompositor::new().expect("init GPU compositor");
    let family = register_system_font(&mut comp).unwrap_or_else(|| "sans-serif".to_string());
    let doc = build_text_tilt_glow_doc(960.0, 540.0, &family);
    let opts = RenderFrameOptions::default();

    let rgba = comp
        .render_frame_rgba(&doc, "scene-tilt-glow", 1.0, &opts, None)
        .expect("render tilt + glow + text frame");

    assert_non_degenerate_frame(&rgba, 960, 540);
    let mut bright_text_pixels = 0usize;
    for y in 160..360u32 {
        for x in 150..800u32 {
            let px = pixel_at(&rgba, 960, x, y);
            if px[0] > 210 && px[1] > 200 {
                bright_text_pixels += 1;
            }
        }
    }
    assert!(
        bright_text_pixels > 500,
        "expected visible bright text glyphs, got {bright_text_pixels} bright pixels"
    );

    let out = save_rgba_png("text_tilt_glow.png", 960, 540, &rgba);
    assert!(out.exists());
}

#[test]
fn test_gpu_3d_lut_and_effects() {
    let mut comp = GpuCompositor::new().expect("init GPU compositor");
    let family = register_system_font(&mut comp).unwrap_or_else(|| "sans-serif".to_string());
    comp.lut_cache_mut()
        .register_lut("cinematic-warm", CubeLut::cinematic_look("golden-hour", 17));

    let doc_plain = build_lut_effects_doc(960.0, 540.0, &family, false);
    let doc_lut = build_lut_effects_doc(960.0, 540.0, &family, true);
    let opts = RenderFrameOptions::default();

    let plain = comp
        .render_frame_rgba(&doc_plain, "scene-lut-fx", 1.0, &opts, None)
        .expect("render without LUT");
    let graded = comp
        .render_frame_rgba(&doc_lut, "scene-lut-fx", 1.0, &opts, None)
        .expect("render with 3D LUT + vignette");

    assert_non_degenerate_frame(&graded, 960, 540);
    let diff = mean_rgb_diff(&plain, &graded);
    assert!(
        diff > 2.0,
        "3D LUT + vignette should measurably change colors (mean RGB diff={diff:.2})"
    );

    let out = save_rgba_png("lut_effects.png", 960, 540, &graded);
    assert!(out.exists());
}

#[test]
fn test_gpu_frame_provider_quality_integration() {
    let doc = build_shapes_gradients_doc(640.0, 360.0);
    let provider = GpuFrameProvider::new(doc.clone()).expect("init GpuFrameProvider");

    let base = provider
        .render_rgba("scene-shapes", 0.5, 320, 180)
        .expect("render via FrameProvider");
    assert_non_degenerate_frame(&base.pixels, 320, 180);

    let solo_req = RenderFrameRequest {
        width: 320,
        height: 180,
        solo: Some(vec!["card-grad".to_string()]),
        no_grain: true,
        background: Some("#000000".to_string()),
        ..RenderFrameRequest::default()
    };
    let solo = provider
        .render_rgba_with_options("scene-shapes", 0.5, &solo_req)
        .expect("render solo layer");
    assert!(
        mean_rgb_diff(&base.pixels, &solo.pixels) > 5.0,
        "solo + background override should produce a distinct frame"
    );

    let ctx = CheckContext::new().with_frame_provider(&provider);
    let opts = CheckOptions {
        pixels: true,
        sample_fps: Some(2.0),
        ..CheckOptions::full()
    };
    let report = check_scene(&doc, &doc.scenes[0], &opts, &ctx).expect("kino-quality check_scene");
    assert_eq!(report.scene_id, "scene-shapes");
    assert!(report.ms < 60_000, "quality pixel pass completed cleanly");
}

#[test]
fn test_gpu_phase1_craft_unblocks_pixels() {
    use kino_schema::{
        CounterAnimation, TextAlign, TextCase, TextRangeStyle, TextStyleRange, TextUnit,
        TextUnitOrder, TimedAnimation,
    };

    let mut comp = GpuCompositor::new().expect("init GPU compositor");
    let opts = RenderFrameOptions {
        width: Some(240),
        height: Some(120),
        include_finish: false,
        no_grain: true,
        ..RenderFrameOptions::default()
    };

    let make_timed = |id: &str,
                      start: f64,
                      duration: f64,
                      from: BTreeMap<String, Value>,
                      to: BTreeMap<String, Value>| {
        TimedAnimation {
            id: id.to_string(),
            name: id.to_string(),
            start,
            duration,
            easing: EasingSpec::Named("linear".to_string()),
            intensity: None,
            from,
            to,
            unit: Some(TextUnit::Layer),
            stagger: Some(0.0),
            delays: None,
            order: Some(TextUnitOrder::Forward),
            order_seed: None,
            scatter: None,
            range: None,
            smoothing: None,
            smoothing_intensity: None,
            text_anchor: None,
            text_clip: None,
            anchor: None,
            motion_path: None,
            enabled: Some(true),
            shadow_channels: None,
            from_current: None,
            preset: None,
            discrete: None,
            keys: None,
            behavior: None,
            fill: None,
            extra: BTreeMap::new(),
        }
    };

    // 1. Per-letter stagger + textClip + Counter visibly change rendered pixels
    {
        let mut sc = create_scene_with_id("s-kinetic");
        sc.width = 240.0;
        sc.height = 120.0;
        sc.duration = 2.0;
        sc.background = Paint::solid("#000000");

        let mut txt = create_layer_with_id(LayerType::Text, "stagger-txt");
        txt.x = 16.0;
        txt.y = 26.0;
        txt.width = 208.0;
        txt.height = 68.0;
        txt.text = "KINO".to_string();
        txt.font_family = "Inter".to_string();
        txt.font_weight = 700.0;
        txt.font_size = 56.0;
        txt.fill = Paint::solid("#ffffff");

        let mut anim = make_timed(
            "a1",
            0.0,
            0.25,
            BTreeMap::from([("y".into(), json!(82.0)), ("opacity".into(), json!(0.0))]),
            BTreeMap::from([("y".into(), json!(26.0)), ("opacity".into(), json!(1.0))]),
        );
        anim.unit = Some(TextUnit::Letters);
        anim.stagger = Some(0.12);
        anim.text_clip = Some(true);
        txt.animations.push(Animation::In(anim));
        sc.layers.push(txt);
        let doc = doc_with_scene(sc);

        let f_early = comp
            .render_frame_rgba(&doc, "s-kinetic", 0.14, &opts, None)
            .expect("render early stagger");
        let f_mid = comp
            .render_frame_rgba(&doc, "s-kinetic", 0.32, &opts, None)
            .expect("render mid stagger");
        let f_done = comp
            .render_frame_rgba(&doc, "s-kinetic", 0.9, &opts, None)
            .expect("render settled stagger");
        assert!(
            mean_rgb_diff(&f_early, &f_mid) > 1.0 && mean_rgb_diff(&f_mid, &f_done) > 1.0,
            "per-letter stagger frames must visibly differ across time"
        );
        // Right half at t=0.14 should still be mostly dark (later letters have not appeared yet)
        let right_lit_early: usize = (0..120)
            .flat_map(|y| (130..230).map(move |x| (y * 240 + x) * 4))
            .filter(|&i| f_early[i] > 100)
            .count();
        let right_lit_done: usize = (0..120)
            .flat_map(|y| (130..230).map(move |x| (y * 240 + x) * 4))
            .filter(|&i| f_done[i] > 100)
            .count();
        assert!(
            right_lit_done > right_lit_early + 50,
            "later letters must arrive after earlier ones (early={right_lit_early}, done={right_lit_done})"
        );

        // Counter text change
        let mut csc = create_scene_with_id("s-counter");
        csc.width = 240.0;
        csc.height = 120.0;
        csc.duration = 2.0;
        csc.background = Paint::solid("#000000");
        let mut cl = create_layer_with_id(LayerType::Text, "cnt");
        cl.x = 20.0;
        cl.y = 26.0;
        cl.width = 200.0;
        cl.height = 68.0;
        cl.text = "0".to_string();
        cl.font_family = "Inter".to_string();
        cl.font_weight = 700.0;
        cl.font_size = 54.0;
        cl.fill = Paint::solid("#ffffff");
        cl.animations.push(Animation::Counter(CounterAnimation {
            id: "c1".into(),
            name: "Count".into(),
            start: 0.0,
            duration: 1.0,
            easing: EasingSpec::Named("linear".into()),
            intensity: None,
            from: 0.0,
            to: 99.0,
            step: 1.0,
            out: None,
            in_effect: None,
            enabled: Some(true),
            extra: BTreeMap::new(),
        }));
        csc.layers.push(cl);
        let cdoc = doc_with_scene(csc);
        let c0 = comp
            .render_frame_rgba(&cdoc, "s-counter", 0.0, &opts, None)
            .expect("counter t=0");
        let c1 = comp
            .render_frame_rgba(&cdoc, "s-counter", 0.5, &opts, None)
            .expect("counter t=0.5");
        assert!(
            mean_rgb_diff(&c0, &c1) > 1.0,
            "counter must visibly update rendered digits"
        );
    }

    // 2. Inline textStyleRanges visibly changes word color & weight
    {
        let mut sc_plain = create_scene_with_id("s-range");
        sc_plain.width = 240.0;
        sc_plain.height = 120.0;
        sc_plain.background = Paint::solid("#000000");
        let mut t_plain = create_layer_with_id(LayerType::Text, "range-txt");
        t_plain.x = 10.0;
        t_plain.y = 32.0;
        t_plain.width = 220.0;
        t_plain.height = 60.0;
        t_plain.text = "HI RED".to_string();
        t_plain.font_family = "Inter".to_string();
        t_plain.font_weight = 400.0;
        t_plain.font_size = 44.0;
        t_plain.fill = Paint::solid("#ffffff");

        let mut sc_styled = sc_plain.clone();
        let mut t_styled = t_plain.clone();
        t_styled.text_style_ranges = Some(vec![TextStyleRange {
            start: 3,
            end: 6,
            style: TextRangeStyle {
                fill: Some(Paint::solid("#ff1010")),
                font_weight: Some(700.0),
                ..Default::default()
            },
        }]);
        sc_plain.layers.push(t_plain);
        sc_styled.layers.push(t_styled);

        let f_plain = comp
            .render_frame_rgba(&doc_with_scene(sc_plain), "s-range", 0.0, &opts, None)
            .expect("plain text");
        let f_styled = comp
            .render_frame_rgba(&doc_with_scene(sc_styled), "s-range", 0.0, &opts, None)
            .expect("styled text");
        let red_pixels = |buf: &[u8]| {
            buf.as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[0] > 180 && p[1] < 60 && p[2] < 60)
                .count()
        };
        assert_eq!(red_pixels(&f_plain), 0);
        assert!(
            red_pixels(&f_styled) > 80,
            "textStyleRanges must color target word red (got {} red px)",
            red_pixels(&f_styled)
        );
    }

    // 3. Porter-Duff destination-out cuts real transparency
    {
        let mut sc = create_scene_with_id("s-pd");
        sc.width = 240.0;
        sc.height = 120.0;
        let mut base = create_layer_with_id(LayerType::Rectangle, "base");
        base.x = 0.0;
        base.y = 0.0;
        base.width = 240.0;
        base.height = 120.0;
        base.fill = Paint::solid("#22cc55");

        let mut hole = create_layer_with_id(LayerType::Rectangle, "hole");
        hole.x = 80.0;
        hole.y = 30.0;
        hole.width = 80.0;
        hole.height = 60.0;
        hole.fill = Paint::solid("#ffffff");
        hole.blend_mode = "destination-out".to_string();

        sc.layers = vec![base, hole];
        let mut trans_opts = opts.clone();
        trans_opts.transparent_background = true;
        let buf = comp
            .render_frame_rgba(&doc_with_scene(sc), "s-pd", 0.0, &trans_opts, None)
            .expect("destination-out");
        let center_idx = (60 * 240 + 120) * 4;
        let corner_idx = (10 * 240 + 10) * 4;
        assert_eq!(
            buf[center_idx + 3],
            0,
            "destination-out must cut alpha to 0 inside hole"
        );
        assert_eq!(buf[corner_idx + 3], 255, "outer area must remain opaque");
        assert!(buf[corner_idx + 1] > 180, "outer area must remain green");
    }

    // 4. General wipes (clock, diamond, barn) + glowing edgeColor visibly differ from linear
    {
        let render_wipe = |comp: &mut GpuCompositor, reveal_val: Value| {
            let mut sc = create_scene_with_id("s-wipe");
            sc.width = 240.0;
            sc.height = 120.0;
            sc.background = Paint::solid("#000000");
            let mut r = create_layer_with_id(LayerType::Rectangle, "box");
            r.x = 0.0;
            r.y = 0.0;
            r.width = 240.0;
            r.height = 120.0;
            r.fill = Paint::solid("#2563eb");
            r.extra.insert("reveal".into(), reveal_val);
            sc.layers.push(r);
            comp.render_frame_rgba(&doc_with_scene(sc), "s-wipe", 0.0, &opts, None)
                .expect("render wipe")
        };

        let f_linear = render_wipe(
            &mut comp,
            json!({"progress": 0.5, "shape": "linear", "angle": 0.0, "softness": 0.0}),
        );
        let f_clock = render_wipe(
            &mut comp,
            json!({"progress": 0.5, "shape": "clock", "angle": -90.0, "centerX": 0.5, "centerY": 0.5, "softness": 0.0}),
        );
        let f_diamond = render_wipe(
            &mut comp,
            json!({"progress": 0.5, "shape": "diamond", "centerX": 0.5, "centerY": 0.5, "softness": 0.0}),
        );
        let f_barn = render_wipe(
            &mut comp,
            json!({"progress": 0.5, "shape": "barn", "angle": 0.0, "centerX": 0.5, "centerY": 0.5, "softness": 0.0}),
        );
        let f_diamond_edge = render_wipe(
            &mut comp,
            json!({"progress": 0.5, "shape": "diamond", "centerX": 0.5, "centerY": 0.5, "softness": 0.0, "edgeColor": "#ff1010", "edgeWidth": 28.0}),
        );

        assert!(
            mean_rgb_diff(&f_linear, &f_clock) > 10.0,
            "clock wipe must differ from linear wipe"
        );
        assert!(
            mean_rgb_diff(&f_linear, &f_diamond) > 10.0,
            "diamond wipe must differ from linear wipe"
        );
        assert!(
            mean_rgb_diff(&f_linear, &f_barn) > 10.0,
            "barn wipe must differ from linear wipe"
        );
        assert!(
            mean_rgb_diff(&f_clock, &f_diamond) > 10.0,
            "clock and diamond wipes must differ"
        );
        let edge_red: usize = f_diamond_edge
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] > 180 && p[2] < 80)
            .count();
        assert!(
            edge_red > 200,
            "edgeColor/edgeWidth must draw visible glowing wipe edge (got {edge_red} px)"
        );
    }

    // 5. Repeater renders multiple displaced copies with opacity falloff
    {
        let mut sc = create_scene_with_id("s-rep");
        sc.width = 240.0;
        sc.height = 120.0;
        sc.background = Paint::solid("#000000");
        let mut sq = create_layer_with_id(LayerType::Rectangle, "dot");
        sq.x = 15.0;
        sq.y = 45.0;
        sq.width = 28.0;
        sq.height = 28.0;
        sq.fill = Paint::solid("#facc15");
        sq.extra.insert("repeatCopies".into(), json!(4.0));
        sq.extra.insert("repeatX".into(), json!(55.0));
        sq.extra.insert("repeatStartOpacity".into(), json!(1.0));
        sq.extra.insert("repeatEndOpacity".into(), json!(0.4));
        sc.layers.push(sq);

        let buf = comp
            .render_frame_rgba(&doc_with_scene(sc), "s-rep", 0.0, &opts, None)
            .expect("repeater");
        let px_r = |x: usize, y: usize| buf[(y * 240 + x) * 4];
        let copy_xs = [29usize, 84, 139, 194];
        for &cx in &copy_xs {
            assert!(
                px_r(cx, 59) > 80,
                "repeater copy at x={cx} should be visible (r={})",
                px_r(cx, 59)
            );
        }
        // Gap between copy 0 and copy 1 remains black
        assert!(px_r(56, 59) < 10, "gap between copies should stay dark");
        // Copy 0 is brighter than copy 3 (opacity falloff)
        assert!(
            px_r(copy_xs[0], 59) > px_r(copy_xs[3], 59) + 60,
            "first copy ({}) should be brighter than last copy ({})",
            px_r(copy_xs[0], 59),
            px_r(copy_xs[3], 59)
        );
    }

    // 6. Rgba16Float shutter accum preserves dark rgb(10,10,10) across 16 samples + full text layout
    {
        let mut sc = create_scene_with_id("s-dark-accum");
        sc.width = 240.0;
        sc.height = 120.0;
        sc.duration = 2.0;
        sc.shutter_angle = Some(180.0);
        sc.background = Paint::solid("#0a0a0a");

        let mut txt = create_layer_with_id(LayerType::Text, "centered-upper");
        txt.x = 10.0;
        txt.y = 30.0;
        txt.width = 220.0;
        txt.height = 60.0;
        txt.text = "hi".to_string();
        txt.font_family = "Inter".to_string();
        txt.font_weight = 700.0;
        txt.font_size = 40.0;
        txt.text_align = TextAlign::Center;
        txt.text_case = TextCase::Upper;
        txt.fill = Paint::solid("#e0e0e0");
        sc.layers.push(txt);
        let doc = doc_with_scene(sc);

        let opts_1 = RenderFrameOptions {
            shutter_samples: 1,
            ..opts.clone()
        };
        let opts_16 = RenderFrameOptions {
            shutter_samples: 16,
            ..opts.clone()
        };
        let f1 = comp
            .render_frame_rgba(&doc, "s-dark-accum", 0.5, &opts_1, None)
            .expect("1 sample");
        let f16 = comp
            .render_frame_rgba(&doc, "s-dark-accum", 0.5, &opts_16, None)
            .expect("16 samples");
        // Corner pixel is pure dark background rgb(10,10,10): Rgba16Float must NOT quantize it to 0.
        let bg_r = f16[0];
        let bg_g = f16[1];
        let bg_b = f16[2];
        assert!(
            (9..=11).contains(&bg_r) && (9..=11).contains(&bg_g) && (9..=11).contains(&bg_b),
            "16-sample Rgba16Float accum must preserve dark rgb(10,10,10), got ({bg_r},{bg_g},{bg_b})"
        );
        // Stationary centered uppercase text must stay identical across shutter samples.
        assert!(
            mean_rgb_diff(&f1, &f16) < 0.5,
            "shutter samples must preserve full TextLayoutInput (align/case/weight)"
        );
    }
}

/// The bars and the finish go over the scene, and a layer marked `aboveLetterbox` goes over both.
#[test]
fn a_layer_above_the_letterbox_is_drawn_over_the_bars() {
    use kino_schema::{ColorSpace, MaskMode, SceneFinish};

    let mut comp = GpuCompositor::new().expect("init GPU compositor");
    let slab = |id: &str, x: f64, fill: &str| {
        let mut slab = create_layer_with_id(LayerType::Rectangle, id);
        (slab.x, slab.y, slab.width, slab.height) = (x, 0.0, 40.0, 90.0);
        slab.fill = Paint::solid(fill);
        slab
    };
    for color_space in [ColorSpace::Srgb, ColorSpace::LinearHdr] {
        for shutter_samples in [1, 4] {
            let mut scene = create_scene_with_id("bars");
            (scene.width, scene.height, scene.duration) = (160.0, 90.0, 2.0);
            scene.color_space = color_space;
            scene.background = Paint::solid("#404040");
            // Bars of 25 px.
            scene.letterbox = Some(4.0);
            scene.finish = Some(SceneFinish {
                black_lift: Some(0.2),
                ..SceneFinish::default()
            });
            let mut title = slab("title", 0.0, "#ff0000");
            title.above_letterbox = Some(true);
            // A mask goes up with the layer it cuts, here the upper half of a second one.
            let mut mask = slab("mask", 40.0, "#ffffff");
            mask.height = 45.0;
            mask.is_mask = true;
            mask.mask_mode = Some(MaskMode::Alpha);
            let mut cut = slab("cut", 40.0, "#00ff00");
            cut.above_letterbox = Some(true);
            scene.layers = vec![title, mask, cut, slab("below", 80.0, "#0000ff")];
            let opts = RenderFrameOptions {
                shutter_samples,
                ..RenderFrameOptions::default()
            };
            let frame = comp
                .render_frame_rgba(&doc_with_scene(scene), "bars", 0.5, &opts, None)
                .expect("render the bars");
            let at = |x, y| {
                let [r, g, b, _] = pixel_at(&frame, 160, x, y);
                [r, g, b]
            };
            let case = format!("{color_space:?}, {shutter_samples} samples");
            for y in [5, 45, 85] {
                assert_eq!(at(20, y), [255, 0, 0], "the title at {y}, {case}");
            }
            assert_eq!(at(60, 5), [0, 255, 0], "the masked layer, {case}");
            assert_eq!(at(60, 85), [0, 0, 0], "the bar where it is cut, {case}");
            for (x, y) in [(100, 5), (100, 85), (150, 5), (150, 85)] {
                assert_eq!(at(x, y), [0, 0, 0], "the bar at {x} {y}, {case}");
            }
            let below = at(100, 45);
            assert!(
                below[2] > 150 && below[0] > 25,
                "the finish lies on the layer below: {below:?}, {case}"
            );
        }
    }
}

#[test]
fn test_gpu_phase2_hdr_optics_pixels() {
    use kino_schema::{ColorSpace, SceneFinish};

    let mut comp = GpuCompositor::new().expect("init GPU compositor");
    let opts_clean = RenderFrameOptions {
        width: Some(240),
        height: Some(120),
        include_finish: true,
        no_grain: true,
        ..RenderFrameOptions::default()
    };

    // (a) LinearHdr pyramidal halation produces wide red/orange scatter around bright highlights
    {
        let build_hal_doc = |halation: Option<f64>| {
            let mut sc = create_scene_with_id("s-hdr-hal");
            sc.width = 240.0;
            sc.height = 120.0;
            sc.duration = 2.0;
            sc.color_space = ColorSpace::LinearHdr;
            sc.background = Paint::solid("#000000");
            sc.finish = halation.map(|h| SceneFinish {
                halation: Some(h),
                ..SceneFinish::default()
            });
            let mut sun = create_layer_with_id(LayerType::Rectangle, "bright-core");
            sun.x = 96.0;
            sun.y = 36.0;
            sun.width = 48.0;
            sun.height = 48.0;
            sun.fill = Paint::solid("#ffffff");
            sc.layers.push(sun);
            doc_with_scene(sc)
        };

        let no_hal = comp
            .render_frame_rgba(&build_hal_doc(None), "s-hdr-hal", 0.5, &opts_clean, None)
            .expect("render LinearHdr without halation");
        let with_hal = comp
            .render_frame_rgba(
                &build_hal_doc(Some(0.95)),
                "s-hdr-hal",
                0.5,
                &opts_clean,
                None,
            )
            .expect("render LinearHdr with pyramidal halation");

        // Sample dark pixel 12 px outside the bright square edge (x=84, y=60, well beyond 4px stub)
        let px_off = pixel_at(&no_hal, 240, 84, 60);
        let px_on = pixel_at(&with_hal, 240, 84, 60);
        assert!(
            px_off[0] <= 4 && px_off[1] <= 4 && px_off[2] <= 4,
            "without halation, pixel 12px outside highlight should be black, got {px_off:?}"
        );
        assert!(
            px_on[0] >= 18 && px_on[0] > px_on[1] + 6 && px_on[1] >= px_on[2],
            "LinearHdr pyramidal halation must cast warm red/orange scatter 12px out, got {px_on:?}"
        );

        // LinearHdr multi-sample shutter accumulation runs cleanly through HDR finish + AgX
        let hdr_shutter_opts = RenderFrameOptions {
            shutter_samples: 4,
            ..opts_clean.clone()
        };
        let hdr_shutter = comp
            .render_frame_rgba(
                &build_hal_doc(Some(0.6)),
                "s-hdr-hal",
                0.5,
                &hdr_shutter_opts,
                None,
            )
            .expect("render LinearHdr shutter accumulation");
        assert!(pixel_at(&hdr_shutter, 240, 120, 60)[0] > 180);
    }

    // (b) Organic silver-halide film grain variance is higher in midtones than near-black/near-white
    {
        let mut sc = create_scene_with_id("s-grain");
        sc.width = 240.0;
        sc.height = 120.0;
        sc.duration = 2.0;
        sc.color_space = ColorSpace::LinearHdr;
        sc.background = Paint::solid("#000000");
        sc.finish = Some(SceneFinish {
            grain: Some(0.95),
            ..SceneFinish::default()
        });

        let bands = [
            ("band-dark", 0.0, "#080808"),
            ("band-mid", 80.0, "#808080"),
            ("band-bright", 160.0, "#f8f8f8"),
        ];
        for (id, x, hex) in bands {
            let mut r = create_layer_with_id(LayerType::Rectangle, id);
            r.x = x;
            r.y = 0.0;
            r.width = 80.0;
            r.height = 120.0;
            r.fill = Paint::solid(hex);
            sc.layers.push(r);
        }
        let doc = doc_with_scene(sc);
        let grain_opts = RenderFrameOptions {
            no_grain: false,
            ..opts_clean.clone()
        };
        let buf = comp
            .render_frame_rgba(&doc, "s-grain", 0.5, &grain_opts, None)
            .expect("render organic film grain");

        let patch_variance = |x0: u32, x1: u32| -> f64 {
            let mut vals = Vec::new();
            for y in 12..108u32 {
                for x in x0..x1 {
                    let px = pixel_at(&buf, 240, x, y);
                    let luma = 0.2126 * f64::from(px[0])
                        + 0.7152 * f64::from(px[1])
                        + 0.0722 * f64::from(px[2]);
                    vals.push(luma);
                }
            }
            let mean = vals.iter().sum::<f64>() / vals.len() as f64;
            vals.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / vals.len() as f64
        };

        let var_dark = patch_variance(10, 70);
        let var_mid = patch_variance(90, 150);
        let var_bright = patch_variance(170, 230);
        assert!(
            var_mid > 12.0 && var_mid > var_dark * 2.5 && var_mid > var_bright * 2.5,
            "organic grain variance must peak in midtones (dark={var_dark:.2}, mid={var_mid:.2}, bright={var_bright:.2})"
        );
    }

    // (c) Real 8-band HSL (color-ranges) shifts red pixels without shifting blue pixels
    {
        let render_hsl = |comp: &mut GpuCompositor, fx_params: &[(&str, Value)]| {
            let mut sc = create_scene_with_id("s-hsl");
            sc.width = 240.0;
            sc.height = 120.0;
            sc.duration = 2.0;
            sc.background = Paint::solid("#000000");

            let mut grp = create_layer_with_id(LayerType::Group, "swatches");
            grp.x = 0.0;
            grp.y = 0.0;
            grp.width = 240.0;
            grp.height = 120.0;
            if !fx_params.is_empty() {
                grp.animations
                    .push(make_effect("fx-hsl", "color-ranges", fx_params));
            }

            let mut red_box = create_layer_with_id(LayerType::Rectangle, "red-patch");
            red_box.parent_id = Some("swatches".to_string());
            red_box.x = 10.0;
            red_box.y = 10.0;
            red_box.width = 100.0;
            red_box.height = 100.0;
            red_box.fill = Paint::solid("#e61e1e");

            let mut blue_box = create_layer_with_id(LayerType::Rectangle, "blue-patch");
            blue_box.parent_id = Some("swatches".to_string());
            blue_box.x = 130.0;
            blue_box.y = 10.0;
            blue_box.width = 100.0;
            blue_box.height = 100.0;
            blue_box.fill = Paint::solid("#1e3ce6");

            sc.layers = vec![grp, red_box, blue_box];
            comp.render_frame_rgba(&doc_with_scene(sc), "s-hsl", 0.5, &opts_clean, None)
                .expect("render color-ranges")
        };

        let base = render_hsl(&mut comp, &[]);
        let red_shifted = render_hsl(&mut comp, &[("redHue", json!(120.0))]);
        let blue_desat = render_hsl(&mut comp, &[("blueSaturation", json!(-0.95))]);

        let base_red = pixel_at(&base, 240, 60, 60);
        let base_blue = pixel_at(&base, 240, 180, 60);
        let sh_red = pixel_at(&red_shifted, 240, 60, 60);
        let sh_blue = pixel_at(&red_shifted, 240, 180, 60);

        assert!(
            sh_red[1] > sh_red[0] + 60,
            "redHue=+120 must rotate red pixels toward green (base={base_red:?}, shifted={sh_red:?})"
        );
        let blue_drift = base_blue[0].abs_diff(sh_blue[0])
            + base_blue[1].abs_diff(sh_blue[1])
            + base_blue[2].abs_diff(sh_blue[2]);
        assert!(
            blue_drift <= 4,
            "redHue=+120 must NOT shift blue pixels (base={base_blue:?}, shifted={sh_blue:?}, drift={blue_drift})"
        );

        let ds_red = pixel_at(&blue_desat, 240, 60, 60);
        let ds_blue = pixel_at(&blue_desat, 240, 180, 60);
        let blue_chroma = ds_blue[2].saturating_sub(ds_blue[0]);
        let red_chroma = ds_red[0].saturating_sub(ds_red[1]);
        assert!(
            blue_chroma < 25 && red_chroma > 140,
            "blueSaturation=-0.95 must desaturate blue ({ds_blue:?}) while keeping red saturated ({ds_red:?})"
        );
    }

    // (d) Multi-frame temporal echo renders distinct lagged ghost trails for a moving layer
    {
        let mut sc = create_scene_with_id("s-echo");
        sc.width = 240.0;
        sc.height = 120.0;
        sc.duration = 2.0;
        sc.background = Paint::solid("#000000");

        let mut dot = create_layer_with_id(LayerType::Rectangle, "mover");
        dot.x = 20.0;
        dot.y = 48.0;
        dot.width = 16.0;
        dot.height = 24.0;
        dot.fill = Paint::solid("#ffffff");
        // Moves linearly 20 -> 220 over 1.0s (200 px/s)
        dot.animations.push(
            serde_json::from_value::<Animation>(json!({
                "kind": "custom",
                "id": "mv-echo",
                "name": "mv-echo",
                "start": 0.0,
                "duration": 1.0,
                "easing": "linear",
                "from": { "x": 20.0 },
                "to": { "x": 220.0 }
            }))
            .expect("move anim"),
        );
        dot.animations.push(make_effect(
            "fx-echo",
            "echo",
            &[
                ("count", json!(3.0)),
                ("every", json!(0.15)),
                ("decay", json!(0.65)),
                ("mode", json!("screen")),
            ],
        ));
        sc.layers.push(dot);

        // At t=0.65s:
        // live x = 20 + 130 = 150 (center 158)
        // ghost 1 (t=0.50s): x = 120 (center 128)
        // ghost 2 (t=0.35s): x = 90  (center 98)
        // ghost 3 (t=0.20s): x = 60  (center 68)
        // gap between live & ghost 1: x = 143 (dark!)
        // ahead of motion: x = 190 (dark!)
        let buf = comp
            .render_frame_rgba(&doc_with_scene(sc), "s-echo", 0.65, &opts_clean, None)
            .expect("render temporal echo");
        let live = pixel_at(&buf, 240, 158, 60)[0];
        let g1 = pixel_at(&buf, 240, 128, 60)[0];
        let g2 = pixel_at(&buf, 240, 98, 60)[0];
        let g3 = pixel_at(&buf, 240, 68, 60)[0];
        let gap = pixel_at(&buf, 240, 143, 60)[0];
        let ahead = pixel_at(&buf, 240, 190, 60)[0];
        assert!(
            live > 240 && g1 > 120 && g2 > 70 && g3 > 35,
            "temporal echo must render distinct lagged ghosts (live={live}, g1={g1}, g2={g2}, g3={g3})"
        );
        assert!(
            live > g1 && g1 > g2 && g2 > g3,
            "echo ghosts must decay monotonically (live={live}, g1={g1}, g2={g2}, g3={g3})"
        );
        assert!(
            gap < 15 && ahead < 5,
            "echo trails must be distinct lagged frames, not a smeared blur (gap={gap}, ahead={ahead})"
        );
    }

    // (e) GPU procedural light-leaks & fog produce smooth continuous gradients + bokeh/embers/sparks/radial CA
    {
        let render_fx_box = |comp: &mut GpuCompositor, effect: &str, params: &[(&str, Value)]| {
            let mut sc = create_scene_with_id("s-proc-fx");
            sc.width = 240.0;
            sc.height = 120.0;
            sc.duration = 2.0;
            sc.background = Paint::solid("#000000");
            let mut r = create_layer_with_id(LayerType::Rectangle, "fx-layer");
            r.x = 0.0;
            r.y = 0.0;
            r.width = 240.0;
            r.height = 120.0;
            r.fill_enabled = false;
            r.animations
                .push(make_effect(&format!("fx-{effect}"), effect, params));
            sc.layers.push(r);
            comp.render_frame_rgba(&doc_with_scene(sc), "s-proc-fx", 0.5, &opts_clean, None)
                .expect("render procedural GPU effect")
        };

        let check_smooth_gradient = |name: &str, buf: &[u8]| {
            let mut min_v = 255u8;
            let mut max_v = 0u8;
            let mut step_sum = 0u64;
            let mut max_step = 0u8;
            let mut count = 0u64;
            for y in 4..116u32 {
                for x in 4..235u32 {
                    let a = pixel_at(buf, 240, x, y);
                    let b = pixel_at(buf, 240, x + 1, y);
                    let la = a[0].max(a[1]).max(a[2]);
                    min_v = min_v.min(la);
                    max_v = max_v.max(la);
                    let d = a[0]
                        .abs_diff(b[0])
                        .max(a[1].abs_diff(b[1]))
                        .max(a[2].abs_diff(b[2]));
                    step_sum += u64::from(d);
                    max_step = max_step.max(d);
                    count += 1;
                }
            }
            let mean_step = step_sum as f64 / count.max(1) as f64;
            assert!(
                max_v.saturating_sub(min_v) >= 20,
                "GPU {name} must produce visible dynamic range (min={min_v}, max={max_v})"
            );
            assert!(
                mean_step < 4.0 && max_step < 24,
                "GPU {name} must produce smooth continuous gradients without hard disc steps (mean_step={mean_step:.2}, max_step={max_step})"
            );
        };

        let leaks = render_fx_box(
            &mut comp,
            "light-leaks",
            &[("opacity", json!(0.85)), ("seed", json!(7.0))],
        );
        check_smooth_gradient("light-leaks", &leaks);

        let fog = render_fx_box(
            &mut comp,
            "fog",
            &[("opacity", json!(0.65)), ("seed", json!(3.0))],
        );
        check_smooth_gradient("fog", &fog);

        for (fx_name, params) in [
            (
                "bokeh",
                vec![("opacity", json!(0.7)), ("count", json!(35.0))],
            ),
            (
                "embers",
                vec![("opacity", json!(1.0)), ("count", json!(180.0))],
            ),
            (
                "sparks",
                vec![("opacity", json!(1.0)), ("count", json!(200.0))],
            ),
        ] {
            let buf = render_fx_box(&mut comp, fx_name, &params);
            let lit = buf
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[0] > 20 || p[1] > 20 || p[2] > 20)
                .count();
            assert!(
                lit > 80,
                "GPU procedural {fx_name} must render visible pixels (got {lit})"
            );
        }

        // Radial r^2 optical chromatic aberration: zero fringe at center, measurable R/B split at outer edge
        let mut sc_ca = create_scene_with_id("s-ca");
        sc_ca.width = 240.0;
        sc_ca.height = 120.0;
        sc_ca.duration = 2.0;
        sc_ca.background = Paint::solid("#000000");

        let mut grp = create_layer_with_id(LayerType::Group, "ca-grp");
        grp.x = 0.0;
        grp.y = 0.0;
        grp.width = 240.0;
        grp.height = 120.0;
        grp.animations.push(make_effect(
            "fx-ca",
            "rgb-shift",
            &[("amount", json!(0.9)), ("where", json!("edges"))],
        ));

        let mut center_bar = create_layer_with_id(LayerType::Rectangle, "center-bar");
        center_bar.parent_id = Some("ca-grp".to_string());
        center_bar.x = 116.0;
        center_bar.y = 45.0;
        center_bar.width = 8.0;
        center_bar.height = 30.0;
        center_bar.fill = Paint::solid("#ffffff");

        let mut edge_bar = create_layer_with_id(LayerType::Rectangle, "edge-bar");
        edge_bar.parent_id = Some("ca-grp".to_string());
        edge_bar.x = 216.0;
        edge_bar.y = 45.0;
        edge_bar.width = 8.0;
        edge_bar.height = 30.0;
        edge_bar.fill = Paint::solid("#ffffff");

        sc_ca.layers = vec![grp, center_bar, edge_bar];
        let ca_buf = comp
            .render_frame_rgba(&doc_with_scene(sc_ca), "s-ca", 0.5, &opts_clean, None)
            .expect("render radial r^2 chromatic aberration");
        let center_px = pixel_at(&ca_buf, 240, 120, 60);
        assert!(
            center_px[0].abs_diff(center_px[2]) <= 4,
            "radial r^2 CA must keep frame center achromatic, got {center_px:?}"
        );
        let max_edge_fringe = (206..234u32)
            .map(|x| {
                let p = pixel_at(&ca_buf, 240, x, 60);
                p[0].abs_diff(p[2])
            })
            .max()
            .unwrap_or(0);
        assert!(
            max_edge_fringe > 60,
            "radial r^2 CA must create strong R/B lateral dispersion near outer edges (max_fringe={max_edge_fringe})"
        );

        // Optical Brown-Conrady lens distortion warps outer edges smoothly while keeping center anchored
        let build_lens_doc = |with_lens: bool| {
            let mut sc = create_scene_with_id("s-lens");
            sc.width = 240.0;
            sc.height = 120.0;
            sc.duration = 2.0;
            sc.background = Paint::solid("#000000");

            let mut g = create_layer_with_id(LayerType::Group, "lens-grp");
            g.x = 0.0;
            g.y = 0.0;
            g.width = 240.0;
            g.height = 120.0;
            if with_lens {
                g.animations.push(make_effect(
                    "fx-lens",
                    "bulge",
                    &[
                        ("amount", json!(0.85)),
                        ("k2", json!(0.15)),
                        ("dispersion", json!(0.08)),
                    ],
                ));
            }

            let mut center_sq = create_layer_with_id(LayerType::Rectangle, "lens-center");
            center_sq.parent_id = Some("lens-grp".to_string());
            center_sq.x = 112.0;
            center_sq.y = 52.0;
            center_sq.width = 16.0;
            center_sq.height = 16.0;
            center_sq.fill = Paint::solid("#ffffff");

            let mut corner_sq = create_layer_with_id(LayerType::Rectangle, "lens-corner");
            corner_sq.parent_id = Some("lens-grp".to_string());
            corner_sq.x = 16.0;
            corner_sq.y = 12.0;
            corner_sq.width = 24.0;
            corner_sq.height = 24.0;
            corner_sq.fill = Paint::solid("#ffffff");

            sc.layers = vec![g, center_sq, corner_sq];
            doc_with_scene(sc)
        };
        let lens_plain = comp
            .render_frame_rgba(&build_lens_doc(false), "s-lens", 0.5, &opts_clean, None)
            .expect("render plain grid");
        let lens_distorted = comp
            .render_frame_rgba(&build_lens_doc(true), "s-lens", 0.5, &opts_clean, None)
            .expect("render lens distortion");
        let lc_plain = pixel_at(&lens_plain, 240, 120, 60);
        let lc_dist = pixel_at(&lens_distorted, 240, 120, 60);
        assert!(
            lc_plain[0] > 240 && lc_dist[0] > 240 && lc_dist[0].abs_diff(lc_dist[2]) <= 4,
            "lens distortion must keep frame center anchored and achromatic (dist={lc_dist:?})"
        );
        assert!(
            mean_rgb_diff(&lens_plain, &lens_distorted) > 1.5,
            "lens distortion must measurably warp outer geometry"
        );
    }
}

#[test]
fn test_gpu_phase5b_camera_motion_materials_procedural_depth_pixels() {
    let mut comp = GpuCompositor::new().expect("init GPU compositor");

    let doc_with_scene = |scene: kino_schema::Scene| {
        let mut doc = create_document();
        doc.scenes = vec![scene];
        doc
    };
    let pixel_at = |buf: &[u8], w: u32, x: u32, y: u32| -> [u8; 4] {
        let off = ((y * w + x) * 4) as usize;
        [buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]
    };
    let mean_rgb_diff = |a: &[u8], b: &[u8]| -> f64 {
        let n = a.len() / 4;
        let mut sum = 0.0;
        for i in 0..n {
            let off = i * 4;
            sum += (a[off] as f64 - b[off] as f64).abs()
                + (a[off + 1] as f64 - b[off + 1] as f64).abs()
                + (a[off + 2] as f64 - b[off + 2] as f64).abs();
        }
        sum / (n as f64 * 3.0)
    };
    let channel_centroid =
        |buf: &[u8], w: u32, h: u32, pred: &dyn Fn([u8; 4]) -> bool| -> (f64, f64) {
            let mut sum_x = 0.0;
            let mut sum_y = 0.0;
            let mut count = 0usize;
            for y in 0..h {
                for x in 0..w {
                    let px = pixel_at(buf, w, x, y);
                    if pred(px) {
                        sum_x += x as f64;
                        sum_y += y as f64;
                        count += 1;
                    }
                }
            }
            assert!(count > 0, "expected matching pixels for centroid");
            (sum_x / count as f64, sum_y / count as f64)
        };
    let row_edge_sharpness = |buf: &[u8], w: u32, y: u32, channel: usize| -> f64 {
        let mut max_grad = 0.0_f64;
        for x in 1..w {
            let a = pixel_at(buf, w, x - 1, y)[channel] as f64;
            let b = pixel_at(buf, w, x, y)[channel] as f64;
            max_grad = max_grad.max((b - a).abs());
        }
        max_grad
    };

    // -------------------------------------------------------------------------
    // (a) 3D Camera Rig: parallax between z=0 vs z=400 + focus-distance DOF blur
    //     + rotated nested clip mask
    // -------------------------------------------------------------------------
    {
        let w = 320u32;
        let h = 180u32;
        let opts = RenderFrameOptions {
            width: Some(w),
            height: Some(h),
            no_grain: true,
            include_finish: false,
            ..RenderFrameOptions::default()
        };
        let mut sc = create_scene_with_id("s-cam3d");
        sc.width = w as f64;
        sc.height = h as f64;
        sc.duration = 2.0;
        sc.background = Paint::solid("#000000");

        let mut cam = create_layer_with_id(LayerType::Camera, "cam3d");
        cam.x = 0.0;
        cam.y = 0.0;
        cam.z = 0.0;
        cam.camera = Some(kino_schema::CameraSpec {
            fov_deg: 50.0,
            focal_length_mm: 50.0,
            focus_distance: 0.0,
            aperture_fstop: 2.0,
            dof_strength: 0.65,
            ..Default::default()
        });
        cam.animations
            .push(Animation::Custom(kino_schema::TimedAnimation {
                id: "cam-pan-x".into(),
                name: "Camera Move".into(),
                start: 0.0,
                duration: 1.0,
                easing: EasingSpec::Named("linear".into()),
                intensity: None,
                from: BTreeMap::from([("x".into(), json!(0.0))]),
                to: BTreeMap::from([("x".into(), json!(80.0))]),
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
                enabled: Some(true),
                shadow_channels: None,
                from_current: None,
                preset: None,
                discrete: None,
                keys: None,
                behavior: None,
                fill: None,
                extra: BTreeMap::new(),
            }));

        // Near red box at z = 0 (top half, sharp in focus)
        let mut near = create_layer_with_id(LayerType::Rectangle, "near-z0");
        near.x = 135.0;
        near.y = 18.0;
        near.z = 0.0;
        near.width = 50.0;
        near.height = 46.0;
        near.fill = Paint::solid("#ff2020");

        // Far blue box at z = 400 (bottom half, out of focus + slower parallax shift)
        let mut far = create_layer_with_id(LayerType::Rectangle, "far-z400");
        far.x = 100.0;
        far.y = 110.0;
        far.z = 400.0;
        far.width = 120.0;
        far.height = 90.0;
        far.fill = Paint::solid("#2060ff");

        sc.layers = vec![cam, near, far];
        let doc = doc_with_scene(sc);
        let f0 = comp
            .render_frame_rgba(&doc, "s-cam3d", 0.0, &opts, None)
            .expect("render cam3d t=0");
        let f1 = comp
            .render_frame_rgba(&doc, "s-cam3d", 1.0, &opts, None)
            .expect("render cam3d t=1");

        let is_red = |px: [u8; 4]| px[0] > 80 && px[2] < 40;
        let is_blue = |px: [u8; 4]| px[2] > 60 && px[0] < 40;
        let (near_x0, near_y0) = channel_centroid(&f0, w, h, &is_red);
        let (near_x1, _) = channel_centroid(&f1, w, h, &is_red);
        let (far_x0, far_y0) = channel_centroid(&f0, w, h, &is_blue);
        let (far_x1, _) = channel_centroid(&f1, w, h, &is_blue);

        let near_shift = (near_x1 - near_x0).abs();
        let far_shift = (far_x1 - far_x0).abs();
        assert!(
            near_shift > 65.0 && far_shift > 15.0 && near_shift > far_shift * 1.8,
            "3D camera parallax must shift z=0 ({near_shift:.1}px) much further than z=400 ({far_shift:.1}px)"
        );

        // DOF check at t=0: near z=0 edge is razor sharp while far z=400 edge is smoothly blurred
        let near_sharp = row_edge_sharpness(&f0, w, near_y0.round() as u32, 0);
        let far_sharp = row_edge_sharpness(&f0, w, far_y0.round() as u32, 2);
        assert!(
            near_sharp > 180.0 && far_sharp < near_sharp * 0.65,
            "DOF must keep z=0 sharp (grad={near_sharp:.1}) while blurring z=400 (grad={far_sharp:.1})"
        );

        // Rotated clip mask check: 45-deg rotated clipping group clips a full white square into a diamond
        let mut sc_clip = create_scene_with_id("s-rotclip");
        sc_clip.width = 160.0;
        sc_clip.height = 160.0;
        sc_clip.background = Paint::solid("#000000");

        let mut g_clip = create_layer_with_id(LayerType::Group, "rot-clip-group");
        g_clip.x = 40.0;
        g_clip.y = 40.0;
        g_clip.width = 80.0;
        g_clip.height = 80.0;
        g_clip.rotation = 45.0;
        g_clip.clip_content = true;
        g_clip.fill_enabled = false;

        let mut big_fill = create_layer_with_id(LayerType::Rectangle, "clip-child");
        big_fill.parent_id = Some("rot-clip-group".into());
        big_fill.x = -60.0;
        big_fill.y = -60.0;
        big_fill.width = 200.0;
        big_fill.height = 200.0;
        big_fill.fill = Paint::solid("#ffffff");

        sc_clip.layers = vec![g_clip, big_fill];
        let clip_opts = RenderFrameOptions {
            width: Some(160),
            height: Some(160),
            no_grain: true,
            include_finish: false,
            ..RenderFrameOptions::default()
        };
        let clip_buf = comp
            .render_frame_rgba(&doc_with_scene(sc_clip), "s-rotclip", 0.0, &clip_opts, None)
            .expect("render rotated clip mask");
        let center_px = pixel_at(&clip_buf, 160, 80, 80);
        // (42, 42) is inside the axis-aligned bounding box of the 45-deg rotated 80x80 square
        // ([23..137]), but OUTSIDE the true rotated diamond!
        let corner_outside_diamond = pixel_at(&clip_buf, 160, 42, 42);
        assert!(
            center_px[0] > 230 && corner_outside_diamond[0] < 15,
            "rotated clip_content must mask to true rotated diamond (center={center_px:?}, outside_corner={corner_outside_diamond:?})"
        );
    }

    // -------------------------------------------------------------------------
    // (c) Variable-Font `fontWght` ink area + `arc`/`wave` Text-on-Path centroids
    // -------------------------------------------------------------------------
    {
        let w = 360u32;
        let h = 180u32;
        let opts = RenderFrameOptions {
            width: Some(w),
            height: Some(h),
            no_grain: true,
            include_finish: false,
            ..RenderFrameOptions::default()
        };

        let mut t_layer = create_layer_with_id(LayerType::Text, "vf-text");
        t_layer.text = "BOLD".into();
        t_layer.font_family = "Inter".into();
        t_layer.font_size = 64.0;
        t_layer.font_weight = 400.0;
        t_layer.x = 40.0;
        t_layer.y = 50.0;
        t_layer.width = 280.0;
        t_layer.height = 90.0;
        t_layer.fill = Paint::solid("#ffffff");
        t_layer
            .animations
            .push(Animation::Custom(kino_schema::TimedAnimation {
                id: "vf-wght".into(),
                name: "Weight".into(),
                start: 0.0,
                duration: 1.0,
                easing: EasingSpec::Named("linear".into()),
                intensity: None,
                from: BTreeMap::from([("fontWght".into(), json!(400.0))]),
                to: BTreeMap::from([("fontWght".into(), json!(700.0))]),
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
                enabled: Some(true),
                shadow_channels: None,
                from_current: None,
                preset: None,
                discrete: None,
                keys: None,
                behavior: None,
                fill: None,
                extra: BTreeMap::new(),
            }));
        let mut sc_vf = create_scene_with_id("s-vf-gpu");
        sc_vf.width = w as f64;
        sc_vf.height = h as f64;
        sc_vf.background = Paint::solid("#000000");
        sc_vf.layers = vec![t_layer];
        let doc_vf = doc_with_scene(sc_vf);

        let light_buf = comp
            .render_frame_rgba(&doc_vf, "s-vf-gpu", 0.0, &opts, None)
            .expect("render wght 400");
        let bold_buf = comp
            .render_frame_rgba(&doc_vf, "s-vf-gpu", 1.0, &opts, None)
            .expect("render wght 700");
        let ink_count =
            |buf: &[u8]| -> usize { buf.as_chunks::<4>().0.iter().filter(|p| p[0] > 128).count() };
        let light_ink = ink_count(&light_buf);
        let bold_ink = ink_count(&bold_buf);
        assert!(
            light_ink > 300 && bold_ink > (light_ink as f64 * 1.18) as usize,
            "animated fontWght 400->700 must measurably thicken rendered glyph ink area (light={light_ink}, bold={bold_ink})"
        );

        // Text-on-path (`arc` and `wave`) displaces glyph vertical centroids compared to straight text
        let render_text_path = |comp: &mut GpuCompositor, tp: Option<kino_schema::TextPathSpec>| {
            let mut tl = create_layer_with_id(LayerType::Text, "tp-text");
            tl.text = "KINETIC".into();
            tl.font_family = "Inter".into();
            tl.font_size = 42.0;
            tl.font_weight = 700.0;
            tl.x = 40.0;
            tl.y = 60.0;
            tl.width = 280.0;
            tl.height = 80.0;
            tl.fill = Paint::solid("#ffffff");
            tl.text_path = tp;
            let mut sc = create_scene_with_id("s-tp");
            sc.width = w as f64;
            sc.height = h as f64;
            sc.background = Paint::solid("#000000");
            sc.layers = vec![tl];
            comp.render_frame_rgba(&doc_with_scene(sc), "s-tp", 0.0, &opts, None)
                .expect("render text path")
        };
        let straight_buf = render_text_path(&mut comp, None);
        let arc_buf = render_text_path(
            &mut comp,
            Some(kino_schema::TextPathSpec {
                kind: kino_schema::TextPathKind::Arc,
                radius: 160.0,
                align_to_tangent: true,
                ..Default::default()
            }),
        );
        let wave_buf = render_text_path(
            &mut comp,
            Some(kino_schema::TextPathSpec {
                kind: kino_schema::TextPathKind::Wave,
                amplitude: 28.0,
                frequency: 1.5,
                align_to_tangent: true,
                ..Default::default()
            }),
        );
        assert!(
            mean_rgb_diff(&straight_buf, &arc_buf) > 2.0,
            "arc textPath must visibly curve rendered text pixels"
        );
        assert!(
            mean_rgb_diff(&straight_buf, &wave_buf) > 2.0,
            "wave textPath must visibly displace rendered text pixels along sine wave"
        );
    }

    // -------------------------------------------------------------------------
    // (d) 3D/Stylized Materials (`extrude`, `chrome`, `glass`, `ink-bleed`)
    // -------------------------------------------------------------------------
    {
        let w = 240u32;
        let h = 140u32;
        let opts = RenderFrameOptions {
            width: Some(w),
            height: Some(h),
            no_grain: true,
            include_finish: false,
            ..RenderFrameOptions::default()
        };
        let render_material =
            |comp: &mut GpuCompositor, mat: Option<kino_schema::LayerMaterialSpec>| {
                let mut bg_bar = create_layer_with_id(LayerType::Rectangle, "mat-bg-stripe");
                bg_bar.x = 0.0;
                bg_bar.y = 50.0;
                bg_bar.width = 240.0;
                bg_bar.height = 40.0;
                bg_bar.fill = Paint::solid("#2244aa");

                let mut tl = create_layer_with_id(LayerType::Text, "mat-title");
                tl.text = "LUX".into();
                tl.font_family = "Inter".into();
                tl.font_size = 72.0;
                tl.font_weight = 700.0;
                tl.x = 30.0;
                tl.y = 25.0;
                tl.width = 180.0;
                tl.height = 95.0;
                tl.fill = Paint::solid("#d0d4dc");
                tl.set_material_spec(mat);

                let mut sc = create_scene_with_id("s-mat");
                sc.width = w as f64;
                sc.height = h as f64;
                sc.background = Paint::solid("#101218");
                sc.layers = vec![bg_bar, tl];
                comp.render_frame_rgba(&doc_with_scene(sc), "s-mat", 0.0, &opts, None)
                    .expect("render material")
            };
        let plain_buf = render_material(&mut comp, None);
        for kind in [
            kino_schema::LayerMaterialKind::Extrude,
            kino_schema::LayerMaterialKind::Chrome,
            kino_schema::LayerMaterialKind::Glass,
            kino_schema::LayerMaterialKind::InkBleed,
        ] {
            let mat_buf = render_material(
                &mut comp,
                Some(kino_schema::LayerMaterialSpec {
                    kind,
                    depth_px: 12.0,
                    bevel_px: 3.0,
                    metallic: 0.9,
                    refraction: 0.8,
                    intensity: 1.2,
                    ..Default::default()
                }),
            );
            let diff = mean_rgb_diff(&plain_buf, &mat_buf);
            assert!(
                diff > 1.5,
                "material {:?} must measurably alter rendered highlights/geometry (diff={diff:.2})",
                kind
            );
        }
    }

    // -------------------------------------------------------------------------
    // (e) All 5 Bounded-Uniform Procedural WGSL Backdrop Presets
    // -------------------------------------------------------------------------
    {
        let w = 192u32;
        let h = 108u32;
        let opts = RenderFrameOptions {
            width: Some(w),
            height: Some(h),
            no_grain: true,
            include_finish: false,
            ..RenderFrameOptions::default()
        };
        for preset in [
            kino_schema::ProceduralBackdropPreset::LiquidMetal,
            kino_schema::ProceduralBackdropPreset::OpticalCaustics,
            kino_schema::ProceduralBackdropPreset::KineticHalftone,
            kino_schema::ProceduralBackdropPreset::VolumetricHaze,
            kino_schema::ProceduralBackdropPreset::ChromaticRibbon,
        ] {
            let mut bg = create_layer_with_id(LayerType::Rectangle, "proc-bg");
            bg.x = 0.0;
            bg.y = 0.0;
            bg.width = w as f64;
            bg.height = h as f64;
            bg.procedural = Some(kino_schema::ProceduralBackdropSpec {
                preset,
                speed: 1.4,
                scale: 1.2,
                detail: 0.65,
                contrast: 1.2,
                seed: 7,
                color_a: "#0b1020".into(),
                color_b: "#3b82f6".into(),
                color_c: Some("#f97316".into()),
                intensity: 1.15,
            });
            let mut sc = create_scene_with_id("s-proc");
            sc.width = w as f64;
            sc.height = h as f64;
            sc.background = Paint::solid("#000000");
            sc.layers = vec![bg];
            let doc = doc_with_scene(sc);

            let f0 = comp
                .render_frame_rgba(&doc, "s-proc", 0.0, &opts, None)
                .expect("render procedural t=0");
            let f1 = comp
                .render_frame_rgba(&doc, "s-proc", 1.0, &opts, None)
                .expect("render procedural t=1");

            // Check non-flat spatial variance
            let lumas: Vec<f64> = f0
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| 0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64)
                .collect();
            let mean = lumas.iter().sum::<f64>() / lumas.len() as f64;
            let var = lumas.iter().map(|&l| (l - mean).powi(2)).sum::<f64>() / lumas.len() as f64;
            let std_dev = var.sqrt();
            assert!(
                std_dev > 8.0,
                "procedural preset {:?} must render a non-flat frame (std_dev={std_dev:.2})",
                preset
            );
            let motion = mean_rgb_diff(&f0, &f1);
            assert!(
                motion > 3.0,
                "procedural preset {:?} must animate over time (diff={motion:.2})",
                preset
            );
        }
    }

    // -------------------------------------------------------------------------
    // (f) ExternalDepthFrame Depth Cut Occlusion (near foreground hides text,
    //     far background reveals text) + invert toggle
    // -------------------------------------------------------------------------
    {
        let w = 200u32;
        let h = 120u32;
        let opts = RenderFrameOptions {
            width: Some(w),
            height: Some(h),
            no_grain: true,
            include_finish: false,
            ..RenderFrameOptions::default()
        };

        // Synthetic depth map: left half is near foreground subject (depth=0.10),
        // right half is far background (depth=0.90).
        let mut depth_vals = vec![0.9_f32; (w * h) as usize];
        for y in 0..h {
            for x in 0..(w / 2) {
                depth_vals[(y * w + x) as usize] = 0.1;
            }
        }
        let mut ext = crate::MemoryLayerSource::new();
        ext.insert_depth_frame(
            Some("footage".into()),
            crate::ExternalDepthFrame {
                width: w,
                height: h,
                values: depth_vals,
            },
        );

        let build_dc_doc = |invert: bool| {
            let mut banner = create_layer_with_id(LayerType::Rectangle, "dc-banner");
            banner.x = 10.0;
            banner.y = 30.0;
            banner.width = 180.0;
            banner.height = 60.0;
            banner.fill = Paint::solid("#00ff66");
            banner.depth_cut = Some(kino_schema::DepthCutSpec {
                z_threshold: 0.5,
                feather: 0.04,
                invert,
                dof_from_depth: 0.0,
                media_layer_id: Some("footage".into()),
            });

            let mut sc = create_scene_with_id("s-depth");
            sc.width = w as f64;
            sc.height = h as f64;
            sc.background = Paint::solid("#000000");
            sc.layers = vec![banner];
            doc_with_scene(sc)
        };

        let buf_norm = comp
            .render_frame_rgba(&build_dc_doc(false), "s-depth", 0.0, &opts, Some(&ext))
            .expect("render depth cut normal");
        let left_px = pixel_at(&buf_norm, w, 40, 60);
        let right_px = pixel_at(&buf_norm, w, 160, 60);
        assert!(
            left_px[1] < 10 && right_px[1] > 235,
            "depth cut must occlude near foreground (left={left_px:?}) while showing over far background (right={right_px:?})"
        );

        let buf_inv = comp
            .render_frame_rgba(&build_dc_doc(true), "s-depth", 0.0, &opts, Some(&ext))
            .expect("render depth cut inverted");
        let inv_left = pixel_at(&buf_inv, w, 40, 60);
        let inv_right = pixel_at(&buf_inv, w, 160, 60);
        assert!(
            inv_left[1] > 235 && inv_right[1] < 10,
            "inverted depth cut must flip visibility (left={inv_left:?}, right={inv_right:?})"
        );
    }
}

#[test]
#[ignore]
fn bench_1080p_gpu_fps() {
    let mut comp = GpuCompositor::new().expect("init GPU compositor");
    let family = register_system_font(&mut comp).unwrap_or_else(|| "sans-serif".to_string());
    comp.lut_cache_mut()
        .register_lut("cinematic-warm", CubeLut::cinematic_look("golden-hour", 17));

    let shapes_doc = build_shapes_gradients_doc(1920.0, 1080.0);
    let fx_doc = build_lut_effects_doc(1920.0, 1080.0, &family, true);
    let opts = RenderFrameOptions {
        width: Some(1920),
        height: Some(1080),
        ..RenderFrameOptions::default()
    };

    for i in 0..5 {
        let _ = comp
            .render_frame_rgba(&shapes_doc, "scene-shapes", i as f64 * 0.033, &opts, None)
            .expect("warmup shapes");
    }
    let t0 = Instant::now();
    for i in 0..30 {
        let buf = comp
            .render_frame_rgba(&shapes_doc, "scene-shapes", i as f64 * 0.033, &opts, None)
            .expect("bench shapes");
        assert_eq!(buf.len(), 1920 * 1080 * 4);
    }
    let shapes_s = t0.elapsed().as_secs_f64();
    let shapes_fps = 30.0 / shapes_s;

    for i in 0..5 {
        let _ = comp
            .render_frame_rgba(&fx_doc, "scene-lut-fx", i as f64 * 0.033, &opts, None)
            .expect("warmup fx");
    }
    let t1 = Instant::now();
    for i in 0..30 {
        let buf = comp
            .render_frame_rgba(&fx_doc, "scene-lut-fx", i as f64 * 0.033, &opts, None)
            .expect("bench fx");
        assert_eq!(buf.len(), 1920 * 1080 * 4);
    }
    let fx_s = t1.elapsed().as_secs_f64();
    let fx_fps = 30.0 / fx_s;

    println!(
        "GPU BENCHMARK ({}): 1080p shapes = {:.1} FPS ({:.2} ms/frame), 1080p LUT+tilt+FX = {:.1} FPS ({:.2} ms/frame)",
        comp.adapter_name(),
        shapes_fps,
        (shapes_s * 1000.0) / 30.0,
        fx_fps,
        (fx_s * 1000.0) / 30.0
    );
}
