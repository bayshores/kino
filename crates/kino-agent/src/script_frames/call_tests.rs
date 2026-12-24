//! Image and video inputs, from the files in the media library to the drawn frame.

use kino_render_gpu::{ExternalLayerSource, RenderFrameOptions};
use kino_store::MediaLibrary;
use serde_json::json;

use crate::stage_media::StageMedia;
use crate::stage_media::tests::script_scene;

/// The film on the left and the still on the right, white where an input has no file.
const SCRIPT: &str = "export default function setup(layer) {
  const g = layer.canvas.getContext('2d');
  return ({ values }) => {
    g.fillStyle = '#fff';
    g.fillRect(0, 0, 64, 64);
    if (values.film) g.drawImage(values.film, 0, 0, 32, 64);
    if (values.still) g.drawImage(values.still, 32, 0, 32, 32);
    if (values.none !== null) throw new Error('an input with no file is not null');
    if (values.film.width !== 160 || values.film.height !== 90) throw new Error('not its own shape');
  };
}
";

#[tokio::test(flavor = "multi_thread")]
async fn a_script_gets_the_picture_its_video_and_image_show_at_each_time() {
    let Some(mut document) = script_scene("Screens") else {
        return;
    };
    let root = std::env::temp_dir().join(format!("kino-films-{}", uuid::Uuid::new_v4()));
    let library = MediaLibrary::open(root.join("media")).unwrap();
    // Red for a second, then blue for a second.
    let clip = root.join("clip.mp4");
    let made = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i"])
        .arg("color=red:s=160x90:r=10:d=1[a];color=blue:s=160x90:r=10:d=1[b];[a][b]concat")
        .args(["-pix_fmt", "yuv420p"])
        .arg(&clip)
        .status()
        .unwrap();
    assert!(made.success());
    let green = root.join("green.svg");
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#0f0" fill-opacity="0.5"/></svg>"##;
    std::fs::write(&green, svg).unwrap();
    let mut srcs = Vec::new();
    for file in [&clip, &green] {
        let made = crate::media_import::import_media_file(&library, file, None, None).await;
        srcs.push(made.unwrap().record.src.unwrap());
    }
    let layer = &mut document.scenes[0].layers[0];
    layer.script = Some(SCRIPT.to_string());
    layer.inputs = serde_json::from_value(json!([
        { "key": "film", "type": "video", "from": 0.5 },
        { "key": "still", "type": "image" },
        { "key": "none", "type": "video" },
    ]))
    .unwrap();
    let values = json!({ "film": srcs[0], "still": srcs[1], "none": "" });
    layer.values = serde_json::from_value(values).unwrap();

    let media = StageMedia::new(&library);
    let scene = document.scenes[0].id.clone();
    let mut compositor = media.compositor(&document).unwrap();
    // The film is half a second ahead of the scene; past its end it holds the last frame; the
    // same time drawn again after another is the same picture.
    for (time, film) in [(0.2, 0), (0.8, 2), (3.5, 2), (0.3, 0)] {
        let source: &dyn ExternalLayerSource = &media;
        let options = RenderFrameOptions::default();
        let frame = compositor
            .render_frame_rgba(&document, &scene, time, &options, Some(source))
            .unwrap();
        assert!(media.problems().is_empty(), "{:?}", media.problems());
        let strongest = |x: usize, y: usize| {
            let pixel = &frame[(y * 64 + x) * 4..][..3];
            let top = (0..3).max_by_key(|c| pixel[*c]).unwrap();
            assert!((0..3).all(|c| c == top || pixel[c] < 60), "{pixel:?}");
            top
        };
        assert_eq!(strongest(16, 32), film, "the film at {time}");
        // Half green over white: its color is as bright as it was, not darkened by its alpha.
        let still = &frame[(16 * 64 + 48) * 4..][..3];
        assert!(
            still[1] > 250 && still[0].abs_diff(127) < 3,
            "{still:?} at {time}"
        );
        assert!(frame[(48 * 64 + 48) * 4..][..3].iter().all(|c| *c > 240));
    }
    std::fs::remove_dir_all(root).unwrap();
}
