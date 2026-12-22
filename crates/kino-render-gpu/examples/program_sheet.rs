//! Draws GPU programs on a word, or on a picture filling the frame, and saves frames to look at
//! while writing one. A program's inputs all show a disc that slides under the word. Also says how
//! long one step of a program that remembers takes:
//! `cargo run --release -p kino-render-gpu --example program_sheet -- <out dir> <word or picture file> <a.wgsl>...`

use std::collections::BTreeMap;
use std::error::Error;
use std::path::Path;
use std::time::Instant;

use kino_anim::create_program_animation;
use kino_render_gpu::{GpuCompositor, MemoryLayerSource, RenderFrameOptions};
use kino_schema::{Animation, Layer, LayerType, Paint, create_document};
use kino_schema::{create_layer_with_id, create_scene_with_id};

const TIMES: [f64; 4] = [0.5, 1.2, 2.2, 3.4];

fn word(text: &str) -> Layer {
    let mut layer = create_layer_with_id(LayerType::Text, "word");
    [layer.x, layer.y, layer.width, layer.height] = [160.0, 340.0, 1600.0, 400.0];
    layer.text = text.to_string();
    layer.font_size = 380.0;
    layer.font_weight = 900.0;
    layer.fill = Paint::solid("#f4efe6");
    layer
}

fn picture(file: &str) -> Layer {
    let mut layer = create_layer_with_id(LayerType::Image, "picture");
    [layer.x, layer.y, layer.width, layer.height] = [0.0, 0.0, 1920.0, 1080.0];
    layer.src = file.to_string();
    layer
}

/// What a program's inputs show: a disc that slides from left to right.
fn disc() -> Result<Layer, Box<dyn Error>> {
    let mut layer = create_layer_with_id(LayerType::Ellipse, "disc");
    [layer.x, layer.y, layer.width, layer.height] = [500.0, 560.0, 420.0, 420.0];
    layer.fill = Paint::solid("#c8452d");
    let slide = serde_json::json!({
        "id": "slide", "name": "Slide", "kind": "custom", "start": 0.0, "duration": 4.0,
        "easing": "linear", "from": { "x": 500.0 }, "to": { "x": 1100.0 },
    });
    layer.animations = vec![serde_json::from_value(slide)?];
    Ok(layer)
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let (Some(out), Some(subject)) = (args.next(), args.next()) else {
        return Err("give an output folder, a word or a picture, and program files".into());
    };
    let (w, h) = (960_u32, 540_u32);
    let mut files = MemoryLayerSource::new();
    let subject = if Path::new(&subject).is_file() {
        files.insert_encoded_image(subject.clone(), &std::fs::read(&subject)?)?;
        picture(&subject)
    } else {
        word(&subject)
    };
    for file in args {
        // Its own compositor, so no program is timed with another one's memory in the way.
        let mut comp = GpuCompositor::new()?;
        let code = std::fs::read_to_string(&file)?;
        let header = kino_program::compile(&code)?.header.clone();
        let rate = f64::from(header.rate);
        let inputs: BTreeMap<_, _> = header
            .inputs
            .iter()
            .map(|input| (input.name.clone(), "disc".to_string()))
            .collect();
        let shows_disc = !inputs.is_empty();
        let mut scene = create_scene_with_id("s");
        (scene.width, scene.height, scene.duration) = (1920.0, 1080.0, 4.0);
        scene.background = Paint::solid("#0b0b0d");
        let mut layer = subject.clone();
        let made = create_program_animation(&code, inputs, &layer, 4.0, "p", &BTreeMap::new())?;
        layer.animations = vec![Animation::Effect(made)];
        scene.layers = vec![layer];
        if shows_disc {
            scene.layers.push(disc()?);
        }
        let mut doc = create_document();
        doc.scenes = vec![scene];
        let opts = RenderFrameOptions {
            width: Some(w),
            height: Some(h),
            ..RenderFrameOptions::default()
        };
        let stem = Path::new(&file).file_stem().unwrap_or_default();
        let mut sheet = image::RgbaImage::new(w * 2, h * 2);
        let mut started = Instant::now();
        for (i, time) in TIMES.into_iter().enumerate() {
            let data = comp.render_frame_rgba(&doc, "s", time, &opts, Some(&files))?;
            if i == 0 {
                started = Instant::now();
            }
            let frame = image::RgbaImage::from_raw(w, h, data).ok_or("a short frame")?;
            let i = i as u32;
            image::imageops::replace(
                &mut sheet,
                &frame,
                i64::from(i % 2 * w),
                i64::from(i / 2 * h),
            );
        }
        let spent = started.elapsed().as_secs_f64() * 1000.0;
        sheet.save(Path::new(&out).join(stem).with_extension("png"))?;
        let ticks = (TIMES[3] - TIMES[0]) * rate;
        println!(
            "{}: {:.2} ms a tick, drawing the frames included",
            stem.to_string_lossy(),
            spent / ticks
        );
    }
    Ok(())
}
