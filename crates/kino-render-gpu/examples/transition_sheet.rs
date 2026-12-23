//! Draws transition programs between two generated moving pictures and saves six frames of each,
//! to look at while writing one:
//! `cargo run --release -p kino-render-gpu --example transition_sheet -- <out dir> <a.wgsl>...`

use std::collections::BTreeMap;
use std::error::Error;
use std::path::Path;
use std::time::Instant;

use kino_anim::{create_program_animation, create_transition_animation};
use kino_render_gpu::{GpuCompositor, RenderFrameOptions};
use kino_schema::{Animation, Layer, LayerType, Paint, create_document};
use kino_schema::{create_layer_with_id, create_scene_with_id};

/// Warm hills that roll left under a sun.
const HILLS: &str = "fn paint(uv: vec2f) -> vec4f {
  var c = mix(vec3f(0.98, 0.72, 0.42), vec3f(0.86, 0.34, 0.28), uv.y);
  let sun = length((uv - vec2f(0.68, 0.34)) * vec2f(aspect, 1.0));
  c = mix(vec3f(1.0, 0.93, 0.74), c, smoothstep(0.13, 0.135, sun));
  for (var i = 0; i < 4; i++) {
    let f = f32(i);
    let x = uv.x * (2.0 + f) + time * (0.1 + f * 0.12) + f * 3.7;
    let ridge = 0.5 + f * 0.12 + 0.07 * sin(x * 2.0) + 0.03 * sin(x * 5.3);
    c = select(c, mix(vec3f(0.55, 0.2, 0.24), vec3f(0.13, 0.07, 0.14), f / 3.0), uv.y > ridge);
  }
  return vec4f(c, 1.0);
}";
/// A tiled floor of blue and white that turns.
const TILES: &str = "fn paint(uv: vec2f) -> vec4f {
  let a = time * 0.35;
  let p = (uv - 0.5) * vec2f(aspect, 1.0) * mat2x2f(cos(a), sin(a), -sin(a), cos(a)) * 5.0;
  let odd = (i32(floor(p.x)) + i32(floor(p.y))) & 1;
  let ring = length(fract(p) - 0.5);
  let dark = select(vec3f(0.06, 0.2, 0.42), vec3f(0.9, 0.94, 0.95), odd == 1);
  let mark = select(vec3f(0.2, 0.62, 0.72), vec3f(0.06, 0.2, 0.42), odd == 1);
  return vec4f(mix(mark, dark, smoothstep(0.27, 0.29, ring)), 1.0);
}";

fn picture(id: &str, code: &str) -> Result<Layer, Box<dyn Error>> {
    let mut layer = create_layer_with_id(LayerType::Rectangle, id);
    [layer.x, layer.y, layer.width, layer.height] = [0.0, 0.0, 1920.0, 1080.0];
    layer.fill = Paint::solid("#808080");
    let none = BTreeMap::new();
    let made = create_program_animation(code, none.clone(), &layer, 4.0, id, &BTreeMap::new())?;
    layer.animations = vec![Animation::Effect(made)];
    Ok(layer)
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let out = args
        .next()
        .ok_or("give an output folder and program files")?;
    let (w, h) = (800_u32, 450_u32);
    let mut comp = GpuCompositor::new()?;
    for file in args {
        let code = std::fs::read_to_string(&file)?;
        let (from, mut to) = (picture("hills", HILLS)?, picture("tiles", TILES)?);
        let shots = BTreeMap::from([("from_shot".to_string(), from.id.clone())]);
        let none = BTreeMap::new();
        let change = create_transition_animation(&code, shots, &to, (1.0, 1.0), "change", &none)?;
        to.animations.push(Animation::Effect(change));
        let mut scene = create_scene_with_id("s");
        (scene.width, scene.height, scene.duration) = (1920.0, 1080.0, 4.0);
        scene.layers = vec![from, to];
        let mut doc = create_document();
        doc.scenes = vec![scene];
        let opts = RenderFrameOptions {
            width: Some(w),
            height: Some(h),
            ..RenderFrameOptions::default()
        };
        let stem = Path::new(&file).file_stem().unwrap_or_default();
        let mut sheet = image::RgbaImage::new(w * 2, h * 3);
        // The first frame also builds the pipelines, so it is left out of the time.
        comp.render_frame_rgba(&doc, "s", 1.0, &opts, None)?;
        let started = Instant::now();
        for (i, at) in [0.0, 0.2, 0.4, 0.6, 0.8, 0.99].into_iter().enumerate() {
            let data = comp.render_frame_rgba(&doc, "s", 1.0 + at, &opts, None)?;
            let frame = image::RgbaImage::from_raw(w, h, data).ok_or("a short frame")?;
            let i = i as u32;
            let (x, y) = (i64::from(i % 2 * w), i64::from(i / 2 * h));
            image::imageops::replace(&mut sheet, &frame, x, y);
        }
        sheet.save(Path::new(&out).join(stem).with_extension("png"))?;
        println!("{}: {:.0?}", stem.to_string_lossy(), started.elapsed());
    }
    Ok(())
}
