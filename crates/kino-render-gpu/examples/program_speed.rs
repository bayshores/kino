//! Times one GPU program of each kind at 1920x1080. Every frame is read back, so each number holds
//! the GPU's work too:
//! `cargo run --release -p kino-render-gpu --example program_speed -- [part of a kind's name] [out dir]`
//!
//! `first`: the first frame a new compositor draws of it, at 1 s, with code never compiled before
//! (a `step` replays the second before it). `again`: the same in another new compositor.
//! `compile`: what new code adds to a frame. `play`: one of the 60 frames after that, on average,
//! and `worst` of them. `pixels` names all 61 pictures, to compare before and after a change.
//! With an out dir, the last picture of each kind is saved there, and `export` is what a frame of a
//! 4 s 1080p MP4 took, encoder and its start included.

use std::collections::BTreeMap;
use std::error::Error;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use kino_anim::{create_program_animation, create_transition_animation};
use kino_render_gpu::export::{ExportJob, ExportOptions, ExportRuntime, run_export_job};
use kino_render_gpu::{CompositorFrameRenderer, GpuCompositor, RenderFrameOptions};
use kino_schema::{Animation, Document, Layer, LayerType, Paint, create_document};
use kino_schema::{create_layer_with_id, create_scene_with_id};

const W: u32 = 1920;
const H: u32 = 1080;
const START: f64 = 1.0;
const FRAMES: u32 = 60;

/// `NONCE` becomes a number the drivers have not compiled before; it is far too small to show.
const KINDS: [(&str, &str); 14] = [
    ("nothing", ""),
    (
        "paint",
        "fn paint(uv: vec2f) -> vec4f { return layer(uv + vec2f(noise(vec2f(uv.y * 20.0, time * 2.0)) * 0.04, NONCE)); }",
    ),
    (
        "paint, behind",
        "//! spill\nfn paint(uv: vec2f) -> vec4f { return vec4f(1.0 - soft_behind(uv + vec2f(sin(time + uv.y * 9.0) * 0.02, NONCE), 24.0).rgb, 1.0); }",
    ),
    (
        "paint, edge",
        "//! spill\nfn paint(uv: vec2f) -> vec4f { let d = edge(uv) + NONCE; return vec4f(1.0, 0.4, 0.1, smoothstep(6.0, 0.0, abs(d - 30.0 - 20.0 * sin(time * 3.0)))); }",
    ),
    (
        "step, rate 60",
        "//! spill\nfn step(uv: vec2f) -> vec4f { return max(was(uv + curl(uv * 3.0) * 0.003) * 0.98 + NONCE, layer(uv)); }\nfn paint(uv: vec2f) -> vec4f { return state(uv); }",
    ),
    (
        "step, own state",
        "//! spill\nfn step(uv: vec2f) -> vec4f { return vec4f(fract(was(uv + curl(uv * 3.0) * 0.003).rgb * 0.99 + noise(uv * 30.0) * 0.02 + NONCE), 1.0); }\nfn paint(uv: vec2f) -> vec4f { return state(uv); }",
    ),
    (
        "force",
        "//! spill\n//! swirl 0.3\nfn force(uv: vec2f) -> vec2f { return vec2f(noise(vec2f(uv.x * 9.0, time * 2.0)) - 0.5, -1.4) * was(uv).a * 900.0; }\nfn step(uv: vec2f) -> vec4f { let ink = layer(uv); return max(carried(uv) * 0.992, vec4f(ink.rgb, 1.0) * ink.a) + NONCE; }\nfn paint(uv: vec2f) -> vec4f { let s = state(uv); return vec4f(s.rgb / max(s.a, 0.001), smoothstep(0.02, 0.7, s.a)); }",
    ),
    (
        "scatter 40000",
        "//! dots 40000\nfn scatter(d0: Dot) -> Dot { var d = d0; d.pos += curl3(d) * 200.0; return d; }\nfn curl3(d: Dot) -> vec3f { return vec3f(curl(d.home * 3.0 + time * 0.2), d.pick.z - 0.5) + NONCE; }",
    ),
    (
        "scatter 400000",
        "//! dots 400000\nfn scatter(d0: Dot) -> Dot { var d = d0; d.pos += curl3(d) * 200.0; return d; }\nfn curl3(d: Dot) -> vec3f { return vec3f(curl(d.home * 3.0 + time * 0.2), d.pick.z - 0.5) + NONCE; }",
    ),
    (
        "letters",
        "//! dots letters\nfn scatter(d0: Dot) -> Dot { var d = d0; d.turn = d.pick * sin(time) * 2.0; d.pos.z += 500.0 * sin(time * 2.0 + d.index) + NONCE; return d; }",
    ),
    (
        "letters, 40 copies",
        "//! dots letters\n//! copies 40\nfn scatter(d0: Dot) -> Dot { var d = d0; d.turn = vec3f(0.35, -0.55, 0.0) + (d.pick - 0.5) * sin(time) * 3.0; d.pos += turn(vec3f(0.0, 0.0, (copies * 0.5 - copy) * 2.0), d.turn) + NONCE; if (copy > 0.0) { d.image = 0.0; d.color = vec4f(vec3f(0.9, 0.3, 0.1) * mix(1.0, 0.25, copy / copies), 1.0); } return d; }",
    ),
    (
        "bend, 40 copies",
        "//! copies 40\nfn bend(uv: vec2f) -> vec3f { return flat_at(uv) + vec3f(0.0, sin(uv.x * 6.0 + time * 3.0) * 60.0 + NONCE, (copies * 0.5 - copy) * 6.0); }",
    ),
    (
        "before, 48 frames",
        "//! spill\n//! history 48 every 0.02\nfn paint(uv: vec2f) -> vec4f { return before(uv.y * 0.9 + NONCE, uv); }",
    ),
    (
        "flow",
        "//! spill\nfn step(uv: vec2f) -> vec4f { return max(was(uv - flow(uv) * 0.5) * 0.97 + NONCE, layer(uv)); }\nfn paint(uv: vec2f) -> vec4f { return state(uv); }",
    ),
];

const CHANGE: &str = "fn paint(uv: vec2f) -> vec4f { let n = noise(uv * 8.0 + NONCE); return mix(from_shot(uv + (n - 0.5) * progress * 0.2), to_shot(uv), smoothstep(n * 0.7, n * 0.7 + 0.3, progress)); }";

fn shape(kind: LayerType, id: &str, at: [f64; 4], fill: &str) -> Layer {
    let mut layer = create_layer_with_id(kind, id);
    [layer.x, layer.y, layer.width, layer.height] = at;
    layer.fill = Paint::solid(fill);
    layer
}

/// Two shapes and a drifting two-line title, with `code` on the title or between the shapes.
fn stage(code: &str, change: bool) -> Result<Document, Box<dyn Error>> {
    let mut scene = create_scene_with_id("s");
    (scene.width, scene.height, scene.duration) = (f64::from(W), f64::from(H), 4.0);
    scene.background = Paint::solid("#101418");
    let card = shape(
        LayerType::Rectangle,
        "card",
        [120.0, 90.0, 900.0, 640.0],
        "#2f5d8a",
    );
    let mut ball = shape(
        LayerType::Ellipse,
        "ball",
        [1100.0, 300.0, 620.0, 620.0],
        "#c9a13b",
    );
    let mut title = shape(
        LayerType::Text,
        "title",
        [160.0, 260.0, 1600.0, 560.0],
        "#f4efe6",
    );
    title.text = "LETTERS THAT\nTUMBLE DOWN".to_string();
    title.font_size = 200.0;
    title.font_weight = 900.0;
    title.animations = vec![serde_json::from_value(serde_json::json!({
        "id": "drift", "name": "Drift", "kind": "custom", "start": 0.0, "duration": 4.0,
        "easing": "linear", "from": { "x": 100.0 }, "to": { "x": 220.0 },
    }))?];
    let none = BTreeMap::new();
    if change {
        let shots = BTreeMap::from([("from_shot".to_string(), card.id.clone())]);
        // Longer than the frames drawn, so all of them run it.
        let made = create_transition_animation(code, shots, &ball, (0.5, 3.0), "fx", &none)?;
        ball.animations = vec![Animation::Effect(made)];
    } else if !code.is_empty() {
        let made = create_program_animation(code, BTreeMap::new(), &title, 4.0, "fx", &none)?;
        title.animations.push(Animation::Effect(made));
    }
    scene.layers = vec![card, ball, title];
    let mut doc = create_document();
    doc.scenes = vec![scene];
    Ok(doc)
}

fn draw(comp: &mut GpuCompositor, doc: &Document, time: f64) -> Result<(Vec<u8>, f64), String> {
    let opts = RenderFrameOptions {
        width: Some(W),
        height: Some(H),
        ..RenderFrameOptions::default()
    };
    let started = Instant::now();
    let data = comp.render_frame_rgba(doc, "s", time, &opts, None);
    let took = started.elapsed().as_secs_f64() * 1000.0;
    Ok((data.map_err(|e| e.to_string())?, took))
}

/// A compositor that has drawn the scene without a program, so its own start is not counted.
fn warm(plain: &Document) -> Result<GpuCompositor, Box<dyn Error>> {
    let mut comp = GpuCompositor::new()?;
    draw(&mut comp, plain, START)?;
    Ok(comp)
}

/// Milliseconds a frame of an MP4 of the whole scene.
fn export(doc: &Document, file: &Path) -> Result<f64, Box<dyn Error>> {
    let options = ExportOptions::mp4(file.with_extension("mp4"));
    let job = ExportJob::new("speed", Arc::new(doc.clone()), "s", options);
    let mut comp = GpuCompositor::new()?;
    let drawing = RenderFrameOptions {
        shutter_samples: 1,
        ..RenderFrameOptions::default()
    };
    let mut renderer = CompositorFrameRenderer::new(&mut comp, doc, "s", drawing, None);
    let started = Instant::now();
    run_export_job(&job, &ExportRuntime::default(), &mut renderer)?;
    Ok(started.elapsed().as_secs_f64() * 1000.0 / (doc.scenes[0].duration * 30.0))
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let only = args.next().unwrap_or_default();
    let out = args.next();
    let plain = stage("", false)?;
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    let mut nonce = u32::try_from(since.as_millis() % 0x0080_0000)?;
    let mut new_code = |code: &str| {
        nonce += 1;
        // Each count is its own 32-bit float: a rounded one would find the driver's kept build.
        let tiny = f32::from_bits(0x0d00_0000 | (nonce & 0x007f_ffff));
        code.replace("NONCE", &format!("({tiny:e} * time)"))
    };
    println!(
        "{:<20}{:>9}{:>9}{:>9}{:>9}{:>9}  pixels",
        "ms at 1920x1080", "first", "again", "compile", "play", "worst"
    );
    for (name, code) in KINDS.into_iter().chain([("transition", CHANGE)]) {
        if !name.contains(&only) {
            continue;
        }
        let change = name == "transition";
        let fresh = new_code(code);
        let doc = stage(&fresh, change)?;
        let mut comp = warm(&plain)?;
        let (_, first) = draw(&mut comp, &doc, START)?;
        drop(comp);
        let mut comp = warm(&plain)?;
        let (picture, again) = draw(&mut comp, &doc, START)?;

        let mut hash = DefaultHasher::new();
        picture.hash(&mut hash);
        let (mut sum, mut worst, mut last) = (0.0_f64, 0.0_f64, picture);
        for i in 1..=FRAMES {
            let time = START + f64::from(i) / 30.0;
            let (picture, took) = draw(&mut comp, &doc, time)?;
            picture.hash(&mut hash);
            (sum, worst, last) = (sum + took, worst.max(took), picture);
        }
        // At 0 s a state has nothing to replay, so new code differs from known code by its build.
        let (_, _) = draw(&mut comp, &doc, 0.0)?;
        let (_, known) = draw(&mut comp, &doc, 0.0)?;
        let other = stage(&new_code(code), change)?;
        let (_, unknown) = draw(&mut comp, &other, 0.0)?;
        println!(
            "{name:<20}{first:>9.1}{again:>9.1}{:>9.1}{:>9.1}{worst:>9.1}  {:016x}",
            unknown - known,
            sum / f64::from(FRAMES),
            hash.finish()
        );
        if let Some(out) = &out {
            let picture = image::RgbaImage::from_raw(W, H, last).ok_or("a short frame")?;
            let file = name.replace([' ', ','], "-");
            let file = Path::new(out).join(file);
            picture.save(file.with_extension("png"))?;
            println!("{:<20}{:>9.1}", "  export", export(&doc, &file)?);
        }
    }
    Ok(())
}
