//! Draws GPU programs on a moving picture, saves frames of each and times them at 1080p, playing
//! and after a jump. Every `//! input` is a second moving picture; a transition goes from it to
//! the first one: `cargo run --release -p kino-render-gpu --example time_sheet -- <out dir> <a.wgsl>...`

use std::collections::BTreeMap;
use std::error::Error;
use std::path::Path;
use std::time::Instant;

use kino_anim::{create_program_animation, create_transition_animation};
use kino_render_gpu::{ExternalRgbaFrame, GpuCompositor, MemoryLayerSource, RenderFrameOptions};
use kino_schema::{Animation, Document, Layer, LayerType, create_document};
use kino_schema::{create_layer_with_id, create_scene_with_id};

const SECONDS: f64 = 6.0;
const CLIP: (u32, u32) = (960, 540);

/// A bar that sweeps left and right, and a disc that goes around, over a slow wash of color.
fn picture(n: u32, back: [f32; 3], ink: [f32; 3]) -> ExternalRgbaFrame {
    let t = n as f32 / 30.0;
    let (w, h) = (CLIP.0 as f32, CLIP.1 as f32);
    let bar = w * (0.5 + 0.38 * (t * 2.6).sin());
    let disc = [
        w * 0.5 + h * 0.3 * (t * 3.1).cos(),
        h * 0.5 + h * 0.3 * (t * 3.1).sin(),
    ];
    let mut rgba = Vec::with_capacity((CLIP.0 * CLIP.1 * 4) as usize);
    for y in 0..CLIP.1 {
        for x in 0..CLIP.0 {
            let (x, y) = (x as f32, y as f32);
            let wash = 0.35 + 0.35 * y / h;
            let mut c = back.map(|v| v * wash);
            if (x - bar).abs() < w * 0.05 {
                c = ink;
            }
            if (x - disc[0]).hypot(y - disc[1]) < h * 0.13 {
                c = [1.0, 0.95, 0.85];
            }
            rgba.extend(c.map(|v| (v * 255.0) as u8));
            rgba.push(255);
        }
    }
    ExternalRgbaFrame {
        width: CLIP.0,
        height: CLIP.1,
        rgba: rgba.into(),
        premultiplied: true,
        content_hash: u64::from(n) + (back[0] * 1e6) as u64,
    }
}

fn clip(id: &str) -> Layer {
    let mut clip = create_layer_with_id(LayerType::Video, id);
    clip.src = format!("{id}.mp4");
    (clip.x, clip.y, clip.width, clip.height) = (0.0, 0.0, 1920.0, 1080.0);
    clip
}

fn document(code: &str) -> Result<Document, Box<dyn Error>> {
    let header = kino_program::check(code)?;
    let (mut one, two) = (clip("one"), clip("two"));
    let none = BTreeMap::new();
    let made = if header.shots {
        let shots = BTreeMap::from([("from_shot".to_string(), two.id.clone())]);
        create_transition_animation(code, shots, &one, (0.5, 5.0), "p", &none)?
    } else {
        let names = header.inputs.iter().map(|input| input.name.clone());
        let inputs = names.map(|name| (name, two.id.clone())).collect();
        create_program_animation(code, inputs, &one, SECONDS, "p", &none)?
    };
    one.animations = vec![Animation::Effect(made)];
    let mut scene = create_scene_with_id("s");
    (scene.width, scene.height, scene.duration) = (1920.0, 1080.0, SECONDS);
    scene.layers = vec![two, one];
    let mut doc = create_document();
    doc.scenes = vec![scene];
    Ok(doc)
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let out = args
        .next()
        .ok_or("give an output folder and program files")?;
    let frames = (SECONDS * 30.0) as u32;
    let mut source = MemoryLayerSource::new();
    for (name, back, ink) in [
        ("one.mp4", [0.10, 0.35, 0.75], [1.0, 0.45, 0.1]),
        ("two.mp4", [0.55, 0.12, 0.25], [0.2, 0.9, 0.7]),
    ] {
        let made = (0..frames).map(|n| picture(n, back, ink)).collect();
        source.insert_video_sequence(name, made);
    }
    let size = |(w, h): (u32, u32)| RenderFrameOptions {
        width: Some(w),
        height: Some(h),
        ..RenderFrameOptions::default()
    };
    let full = size((1920, 1080));
    for file in args {
        let doc = document(&std::fs::read_to_string(&file)?)?;
        let stem = Path::new(&file).file_stem().unwrap_or_default();
        let mut comp = GpuCompositor::new()?;
        let mut draw = |time: f64| comp.render_frame_rgba(&doc, "s", time, &full, Some(&source));
        // The first frame also builds the pipelines, so it counts for nothing.
        draw(4.9)?;
        let mut jumps = Vec::new();
        for time in [1.0, 4.0, 2.0] {
            let started = Instant::now();
            draw(time)?;
            jumps.push(started.elapsed().as_secs_f64() * 1e3);
        }
        let started = Instant::now();
        for i in 1..=60 {
            draw(2.0 + f64::from(i) / 30.0)?;
        }
        let playing = started.elapsed().as_secs_f64() * 1e3 / 60.0;
        println!(
            "{}: {playing:.1} ms a frame playing, {:.0} ms after a jump",
            stem.to_string_lossy(),
            jumps.iter().sum::<f64>() / jumps.len() as f64
        );

        let (w, h) = CLIP;
        let mut sheet = image::RgbaImage::new(w * 2, h * 2);
        for (i, time) in [0.1, 1.5, 3.0, 5.0].into_iter().enumerate() {
            let data = comp.render_frame_rgba(&doc, "s", time, &size(CLIP), Some(&source))?;
            let frame = image::RgbaImage::from_raw(w, h, data).ok_or("a short frame")?;
            let i = i as u32;
            image::imageops::replace(
                &mut sheet,
                &frame,
                i64::from(i % 2 * w),
                i64::from(i / 2 * h),
            );
        }
        sheet.save(Path::new(&out).join(stem).with_extension("png"))?;
    }
    Ok(())
}
