//! Draws grown programs on a word and on a picture, twelve to a sheet, three moments each, and
//! measures which ones do nothing. Hand-run, to look at the grammar after changing it:
//! `cargo run --release -p kino-render-gpu --example grow_sheet -- <out dir> <first seed> <count> [word|picture] [paint|step|scatter|bend] [readable]`

use std::collections::BTreeMap;
use std::error::Error;
use std::path::Path;
use std::time::Instant;

use kino_anim::create_program_animation;
use kino_program::{Form, Wish, compile, grow};
use kino_render_gpu::{GpuCompositor, RenderFrameOptions};
use kino_schema::{Animation, Document, Layer, LayerType, Paint, create_document};
use kino_schema::{create_layer_with_id, create_scene_with_id};

const W: u32 = 320;
const H: u32 = 180;
const TIMES: [f64; 3] = [0.7, 1.9, 3.0];
const PER_SHEET: usize = 12;

/// A made-up view with many colors, soft and hard edges: hills, a sun, a house, a striped awning.
const PICTURE: &str = "fn paint(uv: vec2f) -> vec4f {
  let p = (uv - 0.5) * vec2f(aspect, 1.0);
  var c = mix(vec3f(0.35, 0.68, 0.74), vec3f(0.98, 0.83, 0.62), smoothstep(-0.5, 0.15, p.y));
  c = mix(c, vec3f(0.93, 0.36, 0.2), smoothstep(0.003, -0.003, circle(p - vec2f(0.42, -0.2), 0.15)));
  c = mix(c, vec3f(0.96, 0.94, 0.9), smoothstep(0.52, 0.66, fbm(p * vec2f(2.0, 6.0) + 4.0)) * smoothstep(0.0, -0.3, p.y));
  c = mix(c, vec3f(0.2, 0.42, 0.4), step(0.02 + 0.14 * sin(p.x * 3.0 + 1.0) - 0.05 * noise(vec2f(p.x * 9.0, 1.0)), p.y));
  c = mix(c, vec3f(0.62, 0.71, 0.26) * (0.75 + 0.4 * noise(p * vec2f(20.0, 90.0))), step(0.2 + 0.08 * sin(p.x * 4.0), p.y));
  c = mix(c, vec3f(0.9, 0.87, 0.8), step(rect(p - vec2f(-0.4, 0.1), vec2f(0.2, 0.17), 0.0), 0.0));
  c = mix(c, vec3f(0.72, 0.18, 0.2), step(rect(p - vec2f(-0.4, -0.09), vec2f(0.23, 0.045), 0.0), 0.0) * step(0.5, fract(p.x * 16.0)));
  c = mix(c, vec3f(0.12, 0.16, 0.24), step(rect(p - vec2f(-0.47, 0.13), vec2f(0.045, 0.06), 0.0), 0.0));
  return vec4f(c, 1.0);
}";

fn effect(code: &str, layer: &Layer, id: &str) -> Result<Animation, Box<dyn Error>> {
    let none = BTreeMap::new();
    Ok(Animation::Effect(create_program_animation(
        code,
        BTreeMap::new(),
        layer,
        4.0,
        id,
        &none,
    )?))
}

fn stage(picture: bool, code: Option<&str>) -> Result<Document, Box<dyn Error>> {
    let mut scene = create_scene_with_id("s");
    (scene.width, scene.height, scene.duration) = (1920.0, 1080.0, 4.0);
    scene.background = Paint::solid("#16181a");
    let mut layer;
    if picture {
        layer = create_layer_with_id(LayerType::Rectangle, "picture");
        (layer.x, layer.y, layer.width, layer.height) = (160.0, 90.0, 1600.0, 900.0);
        layer.animations = vec![effect(PICTURE, &layer, "made")?];
    } else {
        layer = create_layer_with_id(LayerType::Text, "word");
        (layer.x, layer.y, layer.width, layer.height) = (160.0, 340.0, 1600.0, 400.0);
        layer.text = "RIVER".to_string();
        layer.font_size = 380.0;
        layer.font_weight = 900.0;
        layer.fill = Paint::solid("#f2b84b");
    }
    if let Some(code) = code {
        let made = effect(code, &layer, "p")?;
        layer.animations.push(made);
    }
    scene.layers = vec![layer];
    let mut doc = create_document();
    doc.scenes = vec![scene];
    Ok(doc)
}

fn shots(comp: &mut GpuCompositor, doc: &Document) -> Result<Vec<Vec<u8>>, Box<dyn Error>> {
    let opts = RenderFrameOptions {
        width: Some(W),
        height: Some(H),
        ..RenderFrameOptions::default()
    };
    TIMES
        .into_iter()
        .map(|t| Ok(comp.render_frame_rgba(doc, "s", t, &opts, None)?))
        .collect()
}

/// The mean difference of two frames, 0 to 100.
fn apart(a: &[u8], b: &[u8]) -> f64 {
    let sum: u64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| u64::from(x.abs_diff(*y)))
        .sum();
    sum as f64 / (a.len() as f64 * 0.75 * 2.55)
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [out, first, count, rest @ ..] = args.as_slice() else {
        return Err("give an output folder, the first seed and how many".into());
    };
    let (first, count): (u64, u64) = (first.parse()?, count.parse()?);
    let has = |word: &str| rest.iter().any(|w| w == word);
    let form = [
        ("paint", Form::Paint),
        ("step", Form::Step),
        ("scatter", Form::Scatter),
        ("bend", Form::Bend),
    ]
    .into_iter()
    .find_map(|(name, form)| has(name).then_some(form));
    let wish = Wish {
        form,
        readable: has("readable"),
        ..Wish::default()
    };
    let picture = has("picture");
    let name = if picture { "picture" } else { "word" };
    let mut comp = GpuCompositor::new()?;
    let plain = shots(&mut comp, &stage(picture, None)?)?;
    let empty = vec![plain[0][..4].to_vec(); (W * H) as usize].concat();
    let seeds: Vec<u64> = (first..first + count).collect();
    for (page, seeds) in seeds.chunks(PER_SHEET).enumerate() {
        let rows = seeds.len().div_ceil(2) as u32;
        let mut sheet = image::RgbaImage::new(W * 6 + 12, rows * (H + 4));
        for (i, seed) in seeds.iter().enumerate() {
            let grown = grow(*seed, &wish);
            if let Err(e) = compile(&grown.code) {
                println!("{seed}: DOES NOT COMPILE {e}\n{}", grown.code);
                continue;
            }
            std::fs::write(Path::new(out).join(format!("{seed}.wgsl")), &grown.code)?;
            let started = Instant::now();
            let frames = shots(&mut comp, &stage(picture, Some(&grown.code))?)?;
            let took = started.elapsed();
            let (column, row) = (i as u32 % 2, i as u32 / 2);
            let mut changed = Vec::new();
            for (n, frame) in frames.iter().enumerate() {
                changed.push(format!(
                    "{:.1}/{:.1}",
                    apart(frame, &plain[n]),
                    apart(frame, &empty)
                ));
                let shot = image::RgbaImage::from_raw(W, H, frame.clone()).ok_or("short")?;
                let x = column * (W * 3 + 12) + n as u32 * W;
                image::imageops::replace(&mut sheet, &shot, i64::from(x), i64::from(row * (H + 4)));
            }
            println!(
                "{seed} [{took:.0?}] changed/visible {} | {}",
                changed.join(" "),
                grown.story
            );
        }
        sheet.save(Path::new(out).join(format!("{name}-{first}-{page}.png")))?;
    }
    Ok(())
}
