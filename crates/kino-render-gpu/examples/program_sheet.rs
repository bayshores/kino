//! Draws GPU programs on a word and saves frames, to look at while writing one:
//! `cargo run --release -p kino-render-gpu --example program_sheet -- <out dir> <word> <a.wgsl>...`

use std::collections::BTreeMap;
use std::error::Error;
use std::path::Path;
use std::time::Instant;

use kino_anim::create_program_animation;
use kino_render_gpu::{GpuCompositor, RenderFrameOptions};
use kino_schema::{Animation, LayerType, Paint, create_document};
use kino_schema::{create_layer_with_id, create_scene_with_id};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let (Some(out), Some(word)) = (args.next(), args.next()) else {
        return Err("give an output folder, a word and program files".into());
    };
    let (w, h) = (960_u32, 540_u32);
    let mut comp = GpuCompositor::new()?;
    for file in args {
        let code = std::fs::read_to_string(&file)?;
        let mut scene = create_scene_with_id("s");
        (scene.width, scene.height, scene.duration) = (1920.0, 1080.0, 4.0);
        scene.background = Paint::solid("#0b0b0d");
        let mut text = create_layer_with_id(LayerType::Text, "word");
        (text.x, text.y, text.width, text.height) = (160.0, 340.0, 1600.0, 400.0);
        text.text = word.clone();
        text.font_size = 380.0;
        text.font_weight = 900.0;
        text.fill = Paint::solid("#f4efe6");
        let made =
            create_program_animation(&code, BTreeMap::new(), &text, 4.0, "p", &BTreeMap::new())?;
        text.animations = vec![Animation::Effect(made)];
        scene.layers = vec![text];
        let mut doc = create_document();
        doc.scenes = vec![scene];
        let opts = RenderFrameOptions {
            width: Some(w),
            height: Some(h),
            ..RenderFrameOptions::default()
        };
        let stem = Path::new(&file).file_stem().unwrap_or_default();
        let started = Instant::now();
        let mut sheet = image::RgbaImage::new(w * 2, h * 2);
        for (i, time) in [0.5, 1.2, 2.2, 3.4].into_iter().enumerate() {
            let data = comp.render_frame_rgba(&doc, "s", time, &opts, None)?;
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
        println!("{}: {:.0?}", stem.to_string_lossy(), started.elapsed());
    }
    Ok(())
}
