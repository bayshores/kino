//! Tests of `camera_track` through whole agent calls.

use std::io::Write;
use std::process::{Command, Stdio};

use kino_anim::evaluate::{EvalContext, evaluate_layer};
use kino_schema::create_document;
use serde_json::{Value, json};

use crate::test_support::TempWorkspace;
use crate::{CallerContext, ToolVerb};

const SIZE: (usize, usize) = (480, 270);
const FOCAL: f64 = 0.9;
const FRAMES: usize = 60;

/// Where the made camera stands in a frame: a step to the side and forward, with a little sway.
fn eye(frame: usize) -> [f64; 3] {
    let k = frame as f64 / FRAMES as f64;
    [1.6 * k, 0.05 * (k * 9.0).sin(), 1.2 * k]
}

/// Where a place shows, in pixels of the 1920 wide scene.
fn shows(p: [f64; 3], frame: usize) -> [f64; 2] {
    let e = eye(frame);
    let far = p[2] - e[2];
    [
        960.0 + 1920.0 * FOCAL * (p[0] - e[0]) / far,
        540.0 + 1920.0 * FOCAL * (p[1] - e[1]) / far,
    ]
}

/// Soft gray blots that never repeat.
fn blots(x: f64, y: f64) -> f64 {
    let dot = |i: f64, j: f64| {
        let v = (i * 127.1 + j * 311.7).sin() * 43_758.545;
        v - v.floor()
    };
    let (i, j) = (x.floor(), y.floor());
    let ease = |v: f64| v * v * (3.0 - 2.0 * v);
    let (u, v) = (ease(x - i), ease(y - j));
    let top = dot(i, j) * (1.0 - u) + dot(i + 1.0, j) * u;
    let low = dot(i, j + 1.0) * (1.0 - u) + dot(i + 1.0, j + 1.0) * u;
    top * (1.0 - v) + low * v
}

/// Films the ground 1.5 below the camera and a wall 12 away.
fn film(file: &std::path::Path) -> bool {
    let size = format!("{}x{}", SIZE.0, SIZE.1);
    let child = Command::new("ffmpeg")
        .args([
            "-v", "error", "-f", "rawvideo", "-pix_fmt", "gray", "-r", "30",
        ])
        .args(["-s", &size, "-i", "-", "-crf", "12", "-pix_fmt", "yuv420p"])
        .arg(file)
        .stdin(Stdio::piped())
        .spawn();
    let Ok(mut child) = child else { return false };
    let mut input = child.stdin.take().expect("a pipe");
    for frame in 0..FRAMES {
        let e = eye(frame);
        let mut picture = Vec::with_capacity(SIZE.0 * SIZE.1);
        for y in 0..SIZE.1 {
            for x in 0..SIZE.0 {
                let w = SIZE.0 as f64;
                let right = (x as f64 + 0.5 - w / 2.0) / w / FOCAL;
                let down = (y as f64 + 0.5 - SIZE.1 as f64 / 2.0) / w / FOCAL;
                let wall = 12.0 - e[2];
                let ground = (1.5 - e[1]) / down.max(1e-9);
                let light = if ground < wall {
                    blots((e[0] + right * ground) * 5.0, (e[2] + ground) * 5.0)
                } else {
                    blots(
                        (e[0] + right * wall) * 2.5 + 90.0,
                        (e[1] + down * wall) * 2.5,
                    )
                };
                picture.push((30.0 + 200.0 * light) as u8);
            }
        }
        if input.write_all(&picture).is_err() {
            return false;
        }
    }
    drop(input);
    child.wait().is_ok_and(|s| s.success())
}

#[tokio::test]
async fn a_sign_and_a_model_stand_on_the_ground_of_a_walking_shot() {
    let ws = TempWorkspace::new("camera-track");
    let svc = ws.service();
    let file = ws.dir.join("walk.mp4");
    if !film(&file) {
        eprintln!("skipping the camera: no ffmpeg here");
        return;
    }
    let call = async |tool: ToolVerb, args: Value| {
        let answer = svc.call(tool, args, CallerContext::for_channel("test"));
        let answer = Box::pin(answer).await.expect("an answer");
        assert!(answer.ok, "{}", answer.text);
        answer
    };
    let made = svc.store().create_project(create_document(), None).await;
    let id = made.expect("a project").document.id;
    let import = json!({ "action": "import", "file": file, "project": id });
    let imported = call(ToolVerb::Project, import).await;
    let src = &imported.data["media"]["src"];
    // The spot on the ground where the foot of the sign and the model go.
    let foot = [0.6, 1.5, 6.0];
    let [x, y] = shows(foot, 0);
    let spot = [x / 19.2, y / 10.8];
    let full = json!({ "x": 0, "y": 0, "width": 1920, "height": 1080 });
    let mut film = full.clone();
    film["src"] = src.clone();
    let mut model = full;
    model["script"] = json!("export default function setup(layer) { return () => {}; }");
    let beside = model.clone();
    let ops = json!([
        { "op": "add_layer", "layerType": "video", "name": "Walk", "properties": film },
        { "op": "add_layer", "layerType": "text", "name": "Sign",
          "properties": { "text": "Sign", "x": 100, "y": 100, "width": 200, "height": 80 } },
        { "op": "add_layer", "layerType": "script", "name": "Model", "properties": model },
        { "op": "track", "layer": "Walk", "camera": true, "name": "street" },
        { "op": "pin", "layer": "Sign", "to": "street", "spot": spot },
        { "op": "pin", "layer": "Model", "to": "street", "spot": spot },
        { "op": "add_layer", "layerType": "script", "name": "Beside", "properties": beside },
        { "op": "pin", "layer": "Beside", "to": "street", "spot": spot, "offset": [100, -50] },
    ]);
    let edited = call(ToolVerb::Edit, json!({ "project": id, "ops": ops })).await;
    let said = "\"Sign\" stands at";
    assert!(edited.text.contains(said), "{}", edited.text);
    let saved = svc.store().get_project(&id).await.unwrap().unwrap();
    let scene = &saved.document.scenes[0];
    let layer = |name: &str| scene.layers.iter().find(|l| l.name == name).expect(name);
    let (sign, model, beside) = (layer("Sign"), layer("Model"), layer("Beside"));
    let context = EvalContext::layer_default();
    for frame in [0, 20, 40, 59] {
        let t = frame as f64 / 30.0 + 0.001;
        let wanted = shows(foot, frame);
        // The sign's middle is half its height over its foot.
        let tall = 40.0 / (1920.0 * FOCAL / 6.0);
        let middle = shows([foot[0], foot[1] - tall, foot[2]], frame);
        let now = evaluate_layer(sign, t, &context).expect("a place");
        let center = [now.x + sign.width / 2.0, now.y + sign.height / 2.0];
        let off = (center[0] - middle[0]).hypot(center[1] - middle[1]);
        assert!(
            off < 6.0,
            "frame {frame}: the sign is at {center:?}, not {middle:?}"
        );
        // The model's 0 is on the spot, in the clip space of a box as big as the scene. With an
        // offset it is that many pixels to the right and up, in the filmed place.
        let pixel = 6.0 / (1920.0 * FOCAL);
        let moved = [foot[0] + 100.0 * pixel, foot[1] - 50.0 * pixel, foot[2]];
        for (layer, wanted) in [(model, wanted), (beside, shows(moved, frame))] {
            let m = super::script_camera(layer, t).expect("a camera");
            let seen = [(m[12] / m[15] + 1.0) * 960.0, (1.0 - m[13] / m[15]) * 540.0];
            let off = (seen[0] - wanted[0]).hypot(seen[1] - wanted[1]);
            let name = &layer.name;
            assert!(
                off < 6.0,
                "frame {frame}: {name} is at {seen:?}, not {wanted:?}"
            );
        }
    }
}
