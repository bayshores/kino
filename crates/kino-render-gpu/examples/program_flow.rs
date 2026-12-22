//! Draws programs driven by `flow()` over a made-up moving clip, saves frames and prints how long
//! a 1080p frame takes: `cargo run --release -p kino-render-gpu --example program_flow -- <out dir>`

use std::collections::BTreeMap;
use std::error::Error;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use kino_anim::create_program_animation;
use kino_render_gpu::raster_cache::{ExternalRgbaFrame, MemoryLayerSource};
use kino_render_gpu::{GpuCompositor, RenderFrameOptions};
use kino_schema::{Animation, LayerType, create_document};
use kino_schema::{create_layer_with_id, create_scene_with_id};

const SIZE: [u32; 2] = [1920, 1080];
const CLIP: [u32; 2] = [960, 540];
const FRAMES: u32 = 61;

const SHOW: &str = "fn paint(uv: vec2f) -> vec4f { return layer(uv); }";
const ARROWS: &str = "\
fn paint(uv: vec2f) -> vec4f {
  let d = flow(uv) * size;
  return vec4f(hsv(atan2(d.y, d.x) / TAU, 1.0, clamp(length(d) / 24.0, 0.0, 1.0)), 1.0);
}";
const TRAIL: &str = "\
//! scale 1
//! rate 30
fn step(uv: vec2f) -> vec4f { return mix(layer(uv), was(uv), 0.95); }";
const MOSH: &str = "\
//! input old
//! scale 1
//! rate 30
fn step(uv: vec2f) -> vec4f {
  if (time < 0.02) { return old(uv); }
  let block = (floor(uv * size / 24.0) + 0.5) * 24.0 / size;
  return was(uv - flow(block));
}";
const DRAG: &str = "\
//! scale 1
fn step(uv: vec2f) -> vec4f { return mix(layer(uv), was(uv - flow(uv) * 0.5), 0.95); }";
const SMOKE: &str = "\
//! scale 0.5
//! rate 30
fn step(uv: vec2f) -> vec4f {
  let push = flow(uv);
  let old = was(uv - was(uv).xy);
  let lift = vec2f(0.0, -0.0006) * old.z + curl(uv * 6.0 + time * 0.3) * 0.0004 * old.z;
  let fast = smoothstep(4.0, 14.0, length(push * size));
  return vec4f(mix(old.xy * 0.985 + lift, push * 0.6, fast * 0.7), max(old.z * 0.975, fast), 1.0);
}
fn paint(uv: vec2f) -> vec4f {
  let s = state(uv).z;
  return vec4f(mix(layer(uv).rgb * 0.35, mix(vec3f(0.9, 0.3, 0.1), vec3f(1.0, 0.95, 0.85), s), s * 0.9), 1.0);
}";

fn hash(x: i32, y: i32) -> f32 {
    let n = (x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663)) as u32;
    (n.wrapping_mul(2_654_435_761) >> 24) as f32 / 255.0
}

fn noise(x: f32, y: f32) -> f32 {
    let (i, j) = (x.floor(), y.floor());
    let (u, v) = (x - i, y - j);
    let at = |dx: i32, dy: i32| hash(i as i32 + dx, j as i32 + dy);
    let top = at(0, 0) + (at(1, 0) - at(0, 0)) * u;
    let low = at(0, 1) + (at(1, 1) - at(0, 1)) * u;
    top + (low - top) * v
}

fn picture(tag: u64, color: impl Fn(f32, f32) -> [f32; 3]) -> ExternalRgbaFrame {
    let mut rgba = Vec::with_capacity((CLIP[0] * CLIP[1] * 4) as usize);
    for y in 0..CLIP[1] {
        for x in 0..CLIP[0] {
            let c = color(x as f32, y as f32).map(|v| (v.clamp(0.0, 1.0) * 255.0) as u8);
            rgba.extend([c[0], c[1], c[2], 255]);
        }
    }
    ExternalRgbaFrame {
        width: CLIP[0],
        height: CLIP[1],
        rgba: Arc::new(rgba),
        premultiplied: true,
        content_hash: tag,
    }
}

/// A slow pan over soft ground, with a speckled ball swinging across it.
fn moving(n: u32) -> ExternalRgbaFrame {
    let t = n as f32 / 30.0;
    let ball = [
        480.0 + 300.0 * (t * 2.2).sin(),
        270.0 - 90.0 * (t * 4.4).cos(),
    ];
    picture(u64::from(n) + 1, |x, y| {
        let (dx, dy) = (x - ball[0], y - ball[1]);
        if dx.hypot(dy) < 120.0 {
            let v = 0.3 + 0.7 * noise(dx / 14.0, dy / 14.0);
            return [v, v * 0.8, v * 0.3];
        }
        let v = 0.15
            + 0.35 * noise((x + t * 45.0) / 40.0, y / 40.0)
            + 0.1 * noise((x + t * 45.0) / 9.0, y / 9.0);
        [v * 0.6, v * 0.8, v]
    })
}

/// A still poster of rings and bars: easy to see bend.
fn still() -> ExternalRgbaFrame {
    picture(9_999, |x, y| {
        let r = (x - 480.0).hypot(y - 270.0);
        if r < 210.0 {
            return if (r / 30.0) as i32 % 2 == 0 {
                [0.92, 0.2, 0.15]
            } else {
                [0.97, 0.93, 0.85]
            };
        }
        if (x / 60.0) as i32 % 2 == 0 {
            [0.1, 0.25, 0.45]
        } else {
            [0.15, 0.55, 0.5]
        }
    })
}

fn main() -> Result<(), Box<dyn Error>> {
    let out = std::env::args().nth(1).ok_or("give an output folder")?;
    let mut source = MemoryLayerSource::new();
    source.insert_video_sequence("new.mp4", (0..FRAMES).map(moving).collect());
    source.insert_video_sequence("old.mp4", vec![still()]);
    for (name, code) in [
        ("layer", SHOW),
        ("arrows", ARROWS),
        ("trail", TRAIL),
        ("mosh", MOSH),
        ("drag", DRAG),
        ("smoke", SMOKE),
    ] {
        let mut scene = create_scene_with_id("s");
        [scene.width, scene.height] = SIZE.map(f64::from);
        scene.duration = 2.0;
        for (id, src) in [("old", "old.mp4"), ("new", "new.mp4")] {
            let mut clip = create_layer_with_id(LayerType::Video, id);
            (clip.x, clip.y) = (0.0, 0.0);
            [clip.width, clip.height] = SIZE.map(f64::from);
            clip.src = src.to_string();
            scene.layers.push(clip);
        }
        let inputs = match name {
            "mosh" => BTreeMap::from([("old".to_string(), "old".to_string())]),
            _ => BTreeMap::new(),
        };
        let clip = &mut scene.layers[1];
        let made = create_program_animation(code, inputs, clip, 2.0, "p", &BTreeMap::new())?;
        clip.animations = vec![Animation::Effect(made)];
        let mut doc = create_document();
        doc.scenes = vec![scene];

        let [w, h] = SIZE;
        let opts = RenderFrameOptions {
            width: Some(w),
            height: Some(h),
            ..RenderFrameOptions::default()
        };
        let mut comp = GpuCompositor::new()?;
        let mut sheet = image::RgbaImage::new(w, h);
        let mut spent = Vec::new();
        for n in 0..FRAMES - 1 {
            let started = Instant::now();
            let time = f64::from(n) / 30.0;
            let data = comp.render_frame_rgba(&doc, "s", time, &opts, Some(&source))?;
            spent.push(started.elapsed().as_secs_f64() * 1_000.0);
            if let Some(i) = [2, 14, 30, 52].iter().position(|&k| k == n) {
                let frame = image::RgbaImage::from_raw(w, h, data).ok_or("a short frame")?;
                let small = image::imageops::thumbnail(&frame, w / 2, h / 2);
                let (x, y) = (i as u32 % 2 * w / 2, i as u32 / 2 * h / 2);
                image::imageops::replace(&mut sheet, &small, i64::from(x), i64::from(y));
            }
        }
        sheet.save(Path::new(&out).join(name).with_extension("png"))?;
        spent.sort_by(f64::total_cmp);
        println!("{name}: {:.1} ms a frame (middle of 60)", spent[30]);
    }
    Ok(())
}
