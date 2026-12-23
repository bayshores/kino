//! Draws GPU programs on a word, or on a picture filling the frame, and saves frames to look at
//! while writing one. A program's inputs all show a disc that slides under the word. Also says how
//! long one step of a program that remembers takes:
//! `cargo run --release -p kino-render-gpu --example program_sheet -- <out dir> <word or picture file> [--over <picture file>] <a.wgsl>...`
//! `--over` puts a picture under it, `--param focus=300,0,-400,-1600` sets a parameter for each of
//! the four frames, `KINO_SHEET_MS=1` times 1920 by 1080 frames too.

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
    let mut args = std::env::args().skip(1).peekable();
    let (Some(out), Some(subject)) = (args.next(), args.next()) else {
        return Err("give an output folder, a word or a picture, and program files".into());
    };
    let (w, h) = (960_u32, 540_u32);
    let timed = std::env::var_os("KINO_SHEET_MS").is_some();
    let mut files = MemoryLayerSource::new();
    let subject = if Path::new(&subject).is_file() {
        files.insert_encoded_image(subject.clone(), &std::fs::read(&subject)?)?;
        picture(&subject)
    } else {
        word(&subject)
    };
    let mut under = Vec::new();
    if args.next_if(|arg| arg == "--over").is_some() {
        let file = args.next().ok_or("give a picture after --over")?;
        files.insert_encoded_image(file.clone(), &std::fs::read(&file)?)?;
        under.push(Layer {
            id: "under".to_string(),
            ..picture(&file)
        });
    }
    let mut turned = None;
    if args.next_if(|arg| arg == "--param").is_some() {
        let given = args.next().ok_or("give name=a,b,c,d after --param")?;
        let (name, values) = given.split_once('=').ok_or("give name=a,b,c,d")?;
        let values: Result<Vec<f64>, _> = values.split(',').map(str::parse).collect();
        turned = Some((name.to_string(), values?));
    }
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
        let made =
            create_program_animation(&code, inputs.clone(), &layer, 4.0, "p", &BTreeMap::new())?;
        layer.animations = vec![Animation::Effect(made)];
        scene.layers = under.clone();
        if shows_disc {
            scene.layers.push(disc()?);
        }
        scene.layers.push(layer);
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
            if let Some((name, values)) = &turned {
                let value = *values.get(i).ok_or("--param needs four values")?;
                let params = BTreeMap::from([(name.clone(), value.into())]);
                let layer = subject.clone();
                let made =
                    create_program_animation(&code, inputs.clone(), &layer, 4.0, "p", &params)?;
                let last = doc.scenes[0].layers.last_mut().ok_or("no layer")?;
                last.animations = vec![Animation::Effect(made)];
            }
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
        if timed {
            let opts = RenderFrameOptions::default();
            comp.render_frame_rgba(&doc, "s", 1.0, &opts, Some(&files))?;
            started = Instant::now();
            for i in 1..=30 {
                let time = 1.0 + f64::from(i) / 60.0;
                comp.render_frame_rgba(&doc, "s", time, &opts, Some(&files))?;
            }
            let spent = started.elapsed().as_secs_f64() * 1000.0 / 30.0;
            println!("{}: {spent:.1} ms a 1080p frame", stem.to_string_lossy());
        }
    }
    Ok(())
}
