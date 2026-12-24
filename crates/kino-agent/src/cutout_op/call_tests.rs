//! Tests of `cutout_op` through whole agent calls.

use serde_json::{Value, json};

use crate::test_support::TempWorkspace;
use crate::{AgentService, CallerContext, ToolVerb};

#[tokio::test]
async fn a_part_with_no_subject_is_tried_once() {
    let ws = TempWorkspace::new("cutout-tried");
    let svc = ws.service();
    let media = format!("{}.webm", uuid::Uuid::new_v4());
    let mut layer = kino_schema::create_layer(kino_schema::LayerType::Video);
    layer.src = format!("/api/media/{media}");
    layer.media_source_duration = 10.0;
    let part = json!({
        "media": media, "range": [0, 5], "fps": 10.0, "frames": 100, "settings": {},
    });
    layer.extra.insert("cutoutPart".into(), part);
    let mut doc = kino_schema::create_document();
    let mut scene = kino_schema::create_scene_with_id("s1");
    scene.duration = 2.0;
    scene.layers = vec![layer];
    doc.scenes = vec![scene];
    // It plays 0-2 s and holds 0.5 s: every edit asks for the rest until it was tried.
    let notes = crate::cutout_op::grow(&svc, &mut doc).await.expect("asked");
    assert!(notes[0].contains("could not be"), "{notes:?}");
    let part = doc.scenes[0].layers[0].extra.get_mut("cutoutPart");
    part.expect("the part")["tried"] = json!([0, 21]);
    let notes = crate::cutout_op::grow(&svc, &mut doc).await.expect("kept");
    assert!(notes.is_empty(), "{notes:?}");
}

/// A drawn clip through the models: `KINO_DRAWN_CLIP=<file> KINO_DRAWN_MODELS=<folder with both
/// .mlpackage> KINO_CUTOUT_HELPER=<helper> cargo test --release -p kino-agent -- --ignored drawn_clip`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "reads a clip and the models named by hand"]
async fn a_drawn_clip_is_cut_out_as_a_drawing() {
    let named = |name: &str| std::path::PathBuf::from(std::env::var(name).expect(name));
    let ws = TempWorkspace::new("cutout-drawn");
    let svc = ws.service();
    let home = svc.config().data_dir.join("models/kino/drawn-figures");
    std::fs::create_dir_all(&home).expect("folder");
    for model in ["finder.mlpackage", "refiner.mlpackage"] {
        std::os::unix::fs::symlink(named("KINO_DRAWN_MODELS").join(model), home.join(model))
            .expect("the model");
    }
    let call = async |verb, input: Value| {
        let caller = CallerContext::for_channel("test");
        let answer = svc.call(verb, input, caller).await.expect("call");
        assert!(answer.ok, "{}", answer.text);
        answer
    };
    let made = json!({ "action": "create", "name": "Drawn" });
    let made = call(ToolVerb::Project, made).await;
    let project = made.data["project"].as_str().or(made.data["id"].as_str());
    let project = project.expect("project").to_string();
    let clip = named("KINO_DRAWN_CLIP");
    let import = json!({ "action": "import", "file": clip, "project": project });
    let src = call(ToolVerb::Project, import).await.data["media"]["src"].clone();
    // A box to drop is cleared, whatever the models find there.
    let ops = json!([
        { "op": "add_layer", "layerType": "video", "name": "Shot",
          "properties": { "src": src, "x": 0, "y": 0, "width": 1920, "height": 1080 } },
        { "op": "cut_out", "layer": "Shot", "drop": [[40, 40, 20, 20]] },
    ]);
    let cut = call(ToolVerb::Edit, json!({ "project": project, "ops": ops })).await;
    assert!(cut.text.contains("(drawn engine"), "{}", cut.text);
    let entry = svc.store().get_project(&project).await.expect("read");
    let layers = entry.expect("project").document.scenes[0].layers.clone();
    let copy = layers.iter().find(|l| l.name == "Shot-subject");
    let (_, file) =
        crate::track_op::library_file(&svc, copy.expect("Shot-subject")).expect("the file");
    let seen = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-c:v", "libvpx-vp9", "-i"])
        .arg(&file)
        .args(["-vf", "alphaextract,scale=100:100", "-frames:v", "1"])
        .args(["-f", "rawvideo", "-pix_fmt", "gray", "-"])
        .output()
        .expect("ffmpeg")
        .stdout;
    let solid = seen.iter().filter(|v| **v > 200).count();
    assert!((500..9000).contains(&solid), "{solid} of 10000 are figure");
    assert!((45..55).all(|y| seen[y * 100 + 45..y * 100 + 55].iter().all(|v| *v < 20)));
}

/// cut_out with the helper: a red square on navy, as a picture and as a clip. The picture's
/// subject and matte become PNGs; the clip's subject a WebM whose copy sits above the text
/// that behind names, and a later op of the same edit names the new layer.
pub(crate) async fn cut_out_body(ws: &TempWorkspace, svc: &AgentService, clips: &str) {
    let edit = |ops: Value| {
        let input = json!({ "project": clips, "ops": ops });
        async move {
            svc.call(ToolVerb::Edit, input, CallerContext::for_channel("test"))
                .await
                .expect("edit")
        }
    };
    let square = "drawbox=x=100:y=60:w=60:h=60:color=0xe61919:t=fill";
    let card = ws.dir.join("card.png");
    let boxed = ws.dir.join("box.mp4");
    for (input, extra, file) in [
        (
            "color=c=0x19285a:s=320x180:d=1",
            vec!["-frames:v", "1"],
            &card,
        ),
        (
            "color=c=0x19285a:s=320x180:r=10:d=1",
            vec!["-pix_fmt", "yuv420p"],
            &boxed,
        ),
    ] {
        let made = std::process::Command::new("ffmpeg")
            .args([
                "-v", "error", "-y", "-f", "lavfi", "-i", input, "-vf", square,
            ])
            .args(extra)
            .arg(file)
            .status();
        assert!(made.is_ok_and(|s| s.success()), "ffmpeg made {file:?}");
    }
    let mut srcs = Vec::new();
    for file in [&card, &boxed] {
        let import = json!({ "action": "import", "file": file, "project": clips });
        let imported = svc
            .call(
                ToolVerb::Project,
                import,
                CallerContext::for_channel("test"),
            )
            .await
            .expect("import");
        srcs.push(
            imported.data["media"]["src"]
                .as_str()
                .expect("src")
                .to_string(),
        );
    }
    let added = edit(json!([
        { "op": "add_layer", "layerType": "image", "name": "Card",
          "properties": { "src": srcs[0], "x": 0, "y": 0, "width": 640, "height": 360 } },
        { "op": "add_layer", "layerType": "video", "name": "Box",
          "properties": { "src": srcs[1], "x": 640, "y": 0, "width": 640, "height": 360 } },
        { "op": "add_layer", "layerType": "text", "name": "Title",
          "properties": { "text": "Behind", "x": 700, "y": 100, "width": 400, "height": 120 } },
    ]))
    .await;
    assert!(added.ok, "{}", added.text);
    let picture = edit(json!([
        { "op": "cut_out", "layer": "Card" },
        { "op": "cut_out", "layer": "Card", "output": "matte", "invert": true },
    ]))
    .await;
    assert!(
        picture.ok && picture.text.contains("card (subject).png"),
        "{}",
        picture.text
    );
    assert!(
        picture.text.contains("card (matte).png"),
        "{}",
        picture.text
    );
    // engine given and a cut-out of the same layer and output made with another engine (here
    // marked "person"): the new one takes its place in the stack, its ID and its name.
    let entry = svc.store().get_project(clips).await.expect("read");
    let entry = entry.expect("project");
    let mut marked = entry.document;
    let layers = &mut marked.scenes[0].layers;
    let at = layers.iter().position(|l| l.name == "Card-subject");
    let at = at.expect("Card-subject");
    let old_id = layers[at].id.clone();
    layers[at]
        .extra
        .insert("cutoutEngine".into(), json!("person"));
    let saved = svc
        .store()
        .update_project(clips, marked, entry.revision, Default::default())
        .await;
    saved.expect("marked person");
    let swapped = edit(json!([{ "op": "cut_out", "layer": "Card", "engine": "subject" }])).await;
    assert!(
        swapped.ok
            && swapped.text.contains("replaced the cut-out \"Card-subject\" made with the person engine by this subject one (same place, ID and name)"),
        "{}",
        swapped.text
    );
    let entry = svc.store().get_project(clips).await.expect("read");
    let layers = entry.expect("project").document.scenes[0].layers.clone();
    let subjects = layers
        .iter()
        .filter(|l| l.extra.get("cutoutOutput") == Some(&json!("subject")))
        .count();
    let now = &layers[at];
    assert_eq!(
        (now.id.as_str(), now.name.as_str(), subjects),
        (old_id.as_str(), "Card-subject", 1)
    );
    assert_eq!(now.extra.get("cutoutEngine"), Some(&json!("subject")));
    let clip = edit(json!([
        { "op": "cut_out", "layer": "Box", "behind": "Title" },
        { "op": "update_layer", "layer": "Box-subject", "properties": { "opacity": 0.9 } },
    ]))
    .await;
    // behind with no engine: no people scan, so the person engine tries first and the
    // subject engine's cut-out is kept.
    assert!(
        clip.ok
            && clip.text.contains("box (subject).webm")
            && clip.text.contains("10 frames")
            && clip
                .text
                .contains("; the person engine found no one in \"Box\" (")
            && clip
                .text
                .contains("behind kept the subject engine's cut-out ("),
        "{}",
        clip.text
    );
    // drop mends that cut-out in place: same ID, nothing right of 40% is left, and a mark that
    // found nothing is named.
    let entry = svc.store().get_project(clips).await.expect("read");
    let layers = entry.expect("project").document.scenes[0].layers.clone();
    let old = layers.iter().find(|l| l.name == "Box-subject");
    let old = old.expect("Box-subject").clone();
    let mended = edit(json!([
        { "op": "cut_out", "layer": "Box", "drop": [[40, 0, 60, 100], { "point": [5, 5], "to": 0.5 }] }
    ]))
    .await;
    assert!(
        mended.ok
            && mended.text.contains("replaced the cut-out \"Box-subject\"")
            && mended.text.contains("drop [5, 5] found no"),
        "{}",
        mended.text
    );
    let entry = svc.store().get_project(clips).await.expect("read");
    let layers = entry.expect("project").document.scenes[0].layers.clone();
    let now = layers.iter().filter(|l| l.name.starts_with("Box-subject"));
    let now: Vec<_> = now.collect();
    assert_eq!((now.len(), &now[0].id, now[0].opacity), (1, &old.id, 0.9));
    assert_ne!(now[0].src, old.src);
    let right = |l: &kino_schema::Layer| {
        let rows = l.extra["subjectPath"].as_array().expect("path").clone();
        rows.iter()
            .filter_map(|r| r[3].as_f64())
            .fold(0.0, f64::max)
    };
    assert!(
        right(now[0]) < right(&old),
        "{:?}",
        now[0].extra["subjectPath"]
    );
    // An empty list goes back to the cut-out with no marks, kept from before.
    let back = edit(json!([{ "op": "cut_out", "layer": "Box", "keep": [] }])).await;
    assert!(back.ok && back.text.contains("cached"), "{}", back.text);
    let again = edit(json!([{ "op": "cut_out", "layer": "Box", "name": "Box again" }])).await;
    assert!(again.ok && again.text.contains("cached"), "{}", again.text);
    // Past the wait (none here, 50 s in the app) the edit answers that the cut-out is still
    // being made and changes nothing; it goes on, so the same edit sent again gets it.
    let grown = json!([{ "op": "cut_out", "layer": "Box", "grow": 1, "name": "Box grown" }]);
    crate::cutout_op::NO_WAIT.with(|wait| wait.set(true));
    let early = edit(grown.clone()).await;
    crate::cutout_op::NO_WAIT.with(|wait| wait.set(false));
    assert!(
        !early.ok
            && early.text.contains("the cut-out of \"Box\" is still being made (0% done); nothing was changed. Send the same edit again in a minute: the finished cut-out is kept, so it then answers at once.")
            && early.next.as_deref().is_some_and(|n| n.starts_with("edit {") && n.contains("\"retry\"")),
        "{} | {:?}",
        early.text,
        early.next
    );
    // With other ops, those are saved; the cut_out and the op that uses its copy are put off
    // with the call that sends them again.
    crate::cutout_op::NO_WAIT.with(|wait| wait.set(true));
    let others = edit(json!([
        grown[0],
        { "op": "update_layer", "layer": "Title", "properties": { "opacity": 0.7 } },
        { "op": "update_layer", "layer": "Box grown", "properties": { "opacity": 0.5 } },
    ]))
    .await;
    crate::cutout_op::NO_WAIT.with(|wait| wait.set(false));
    assert!(
        others.ok
            && others.text.contains("deferred [0,2]: the cut-out of \"Box\" is still being made (")
            && others.text.contains("These ops were not applied (the other ops of the edit were saved). Send them again in a minute: the finished cut-out is kept, so it then answers at once.")
            && others.next.as_deref().is_some_and(|n| n.starts_with("edit {\"ops\":[{") && n.contains("Box grown") && !n.contains("Title")),
        "{} | {:?}",
        others.text,
        others.next
    );
    let entry = svc.store().get_project(clips).await.expect("read");
    let layers = entry.expect("project").document.scenes[0].layers.clone();
    let title = layers.iter().find(|l| l.name == "Title").expect("title");
    assert_eq!(title.opacity, 0.7);
    assert!(!layers.iter().any(|l| l.name == "Box grown"));
    let later = edit(grown).await;
    assert!(
        later.ok && later.text.contains("\"Box grown\" plays"),
        "{}",
        later.text
    );
    // A clip whose picture starts 0.3 s after its file (sound from 0): the cut-out holds its
    // first picture 3 frames (at 10 fps) so it lines up with the clip (`leadPad`: 10 + 3).
    let late = ws.dir.join("late.mp4");
    let made = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=r=48000:cl=mono",
        ])
        .args(["-itsoffset", "0.3", "-f", "lavfi", "-i"])
        .arg("color=c=0x19285a:s=320x180:r=10:d=1")
        .args([
            "-map", "0:a", "-map", "1:v", "-vf", square, "-pix_fmt", "yuv420p",
        ])
        .args(["-c:a", "aac", "-t", "1.3"])
        .arg(&late)
        .status();
    assert!(made.is_ok_and(|s| s.success()), "ffmpeg made late.mp4");
    let import = json!({ "action": "import", "file": late, "project": clips });
    let caller = CallerContext::for_channel("test");
    let imported = svc.call(ToolVerb::Project, import, caller).await;
    let late_src = imported.expect("import").data["media"]["src"].clone();
    let late_cut = edit(json!([
        { "op": "add_layer", "layerType": "video", "name": "Late",
          "properties": { "src": late_src, "x": 0, "y": 360, "width": 640, "height": 360 } },
        { "op": "cut_out", "layer": "Late" },
    ]))
    .await;
    assert!(late_cut.ok, "{}", late_cut.text);
    let entry = svc.store().get_project(clips).await.expect("read");
    let late_doc = entry.expect("project").document;
    let copy = late_doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.name == "Late-subject");
    let (_, late_file) = crate::track_op::library_file(svc, copy.expect("Late-subject"))
        .expect("the cut-out's file");
    let counted = std::process::Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0", "-count_frames"])
        .args(["-show_entries", "stream=nb_read_frames", "-of", "csv=p=0"])
        .arg(&late_file)
        .output()
        .expect("ffprobe");
    assert_eq!(String::from_utf8_lossy(&counted.stdout).trim(), "13");
    // A short shot of a longer clip cuts out only what it plays. Asked again it is the kept
    // one, and an edit that makes the copy play a later part cuts that part out too.
    let long = ws.dir.join("long.mp4");
    let made = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("color=c=0x19285a:s=320x180:r=10:d=8")
        .args(["-vf", square, "-pix_fmt", "yuv420p"])
        .arg(&long)
        .status();
    assert!(made.is_ok_and(|s| s.success()), "ffmpeg made long.mp4");
    let import = json!({ "action": "import", "file": long, "project": clips });
    let caller = CallerContext::for_channel("test");
    let imported = svc.call(ToolVerb::Project, import, caller).await;
    let long_src = imported.expect("import").data["media"]["src"].clone();
    let part = edit(json!([
        { "op": "add_layer", "layerType": "video", "name": "Long",
          "properties": { "src": long_src, "x": 640, "y": 360, "width": 640, "height": 360,
                          "mediaDuration": 1 } },
        { "op": "cut_out", "layer": "Long" },
    ]))
    .await;
    assert!(
        part.ok && part.text.contains("only the clip's 0-1.6 s were cut out"),
        "{}",
        part.text
    );
    let kept = edit(json!([{ "op": "cut_out", "layer": "Long", "name": "Long again" }])).await;
    assert!(kept.ok && kept.text.contains("cached"), "{}", kept.text);
    let slipped = edit(json!([
        { "op": "update_layer", "layer": "Long-subject", "properties": { "mediaOffset": 5 } }
    ]))
    .await;
    assert!(
        slipped.ok
            && slipped
                .text
                .contains("\"Long-subject\" now plays the clip's 5-6"),
        "{}",
        slipped.text
    );
    let quiet = edit(json!([
        { "op": "update_layer", "layer": "Long-subject", "properties": { "opacity": 0.8 } }
    ]))
    .await;
    assert!(
        quiet.ok && !quiet.text.contains("now plays"),
        "{}",
        quiet.text
    );
    // The picture and the clip without their subject: navy where the red square was, in a
    // copy right above the layer, and the subject goes on top of that.
    let cleaned = edit(json!([
        { "op": "cut_out", "layer": "Card", "output": "background" },
        { "op": "cut_out", "layer": "Late", "output": "background" },
    ]))
    .await;
    assert!(
        cleaned.ok && cleaned.text.contains("\"Late-background\" hides \"Late\""),
        "{}",
        cleaned.text
    );
    let entry = svc.store().get_project(clips).await.expect("read");
    let layers = entry.expect("project").document.scenes[0].layers.clone();
    let place = |name: &str| layers.iter().position(|l| l.name == name).expect("layer");
    // Asked for again it takes the first one's place, which would hide it.
    let again = edit(json!([{ "op": "cut_out", "layer": "Card", "output": "background" }])).await;
    assert!(
        again.ok && (again.text).contains("replaced the cut-out \"Card-background\" (same place"),
        "{}",
        again.text
    );
    assert_eq!(place("Late-background"), place("Late") + 1);
    assert_eq!(place("Late-subject"), place("Late") + 2);
    for name in ["Card-background", "Late-background"] {
        let (_, file) = crate::track_op::library_file(svc, &layers[place(name)]).expect("file");
        let seen = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&file)
            .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
            .output()
            .expect("ffmpeg");
        let square = &seen.stdout[(90 * 320 + 130) * 3..][..3];
        assert!(square[0] < 60 && square[2] > 60, "{name}: {square:?}");
    }
    // points keep the object under them (followed through the clip); a point on the navy
    // background finds none, and points must be in % of the picture.
    let picked = edit(json!([
        { "op": "cut_out", "layer": "Box", "points": [[40, 50]], "time": 0.5, "name": "Box picked" }
    ]))
    .await;
    assert!(
        picked.ok
            && picked.text.contains("10 frames")
            && picked
                .text
                .contains("points kept 1 object picked at frame 5"),
        "{}",
        picked.text
    );
    // The cut-out's own name corrects it in place; a piece of a thing needs the model.
    let corrected = edit(json!([
        { "op": "cut_out", "layer": "Box", "points": [[42, 50]], "name": "Box picked" }
    ]))
    .await;
    let entry = svc.store().get_project(clips).await.expect("read");
    let layers = entry.expect("project").document.scenes[0].layers.clone();
    let named = layers.iter().filter(|l| l.name.starts_with("Box picked"));
    assert!(corrected.ok && named.count() == 1, "{}", corrected.text);
    let piece = edit(json!([
        { "op": "cut_out", "layer": "Box", "points": [{ "point": [40, 50], "part": true }] }
    ]))
    .await;
    assert!(
        !piece.ok && piece.text.contains("cannot be used now"),
        "{}",
        piece.text
    );
    let nothing = edit(json!([
        { "op": "cut_out", "layer": "Box", "points": [[90, 90]] }
    ]))
    .await;
    assert!(
        !nothing.ok
            && nothing
                .text
                .contains("Apple Vision found no object under points [90,90] at 0 s"),
        "{}",
        nothing.text
    );
    for (ops, said) in [
        (
            json!({ "points": [[120, 0]] }),
            "points must be 1 to 24 spots",
        ),
        (json!({ "exclude": [[5, 5]] }), "exclude goes with points"),
        (
            json!({ "drop": [{ "box": [90, 0, 30, 10] }] }),
            "drop must be a list of up to 24 places in % of the clip's own picture",
        ),
        (
            json!({ "keep": [[5, 5]], "output": "outline" }),
            "does not apply to output \"outline\"",
        ),
        (
            json!({ "points": [[40, 50]], "engine": "person" }),
            "points pick among",
        ),
    ] {
        let mut op = json!({ "op": "cut_out", "layer": "Box" });
        op.as_object_mut()
            .expect("op")
            .extend(ops.as_object().expect("fields").clone());
        let refused = edit(json!([op])).await;
        assert!(
            !refused.ok && refused.text.contains(said),
            "{}",
            refused.text
        );
    }
    // Line art traces the cut-out's subject (its alpha is the matte), on twos.
    let lines = edit(json!([{ "op": "trace_image", "layer": "Box", "lines": true }])).await;
    assert!(
        lines.ok
            && lines
                .text
                .contains("\"lines\" draws 5 drawings (5 a second, matte cut-out)"),
        "{}",
        lines.text
    );
    // outline: a path of the square's edge every 2 frames, shown only in its own span.
    let refused = edit(json!([
        { "op": "cut_out", "layer": "Box", "output": "outline", "grow": 2 }
    ]))
    .await;
    assert!(
        !refused.ok
            && refused
                .text
                .contains("does not apply to output \"outline\""),
        "{}",
        refused.text
    );
    let traced = edit(json!([
        { "op": "cut_out", "layer": "Box", "output": "outline", "step": 2, "width": 4,
          "color": "#00ff88", "at": 0.2, "dur": 0.5 }
    ]))
    .await;
    assert!(
        traced.ok
            && traced.text.contains("\"Box-outline\" traces the outline")
            && traced.text.contains("5 shapes every 2 frames")
            && traced.text.contains("shows 0.2-0.7 s"),
        "{}",
        traced.text
    );
    let found = svc.store().get_project(clips).await.expect("read");
    let document = found.expect("project").document;
    let layers = &document.scenes[0].layers;
    let at = |name: &str| layers.iter().position(|l| l.name == name);
    let outline = &layers[at("Box-outline").expect("the outline")];
    let morph = outline.animations.iter().find_map(|a| match a {
        kino_schema::Animation::Custom(t) => t.keys.as_ref().map(Vec::len),
        _ => None,
    });
    assert_eq!(
        (outline.layer_type.as_str(), outline.stroke_width, morph),
        ("path", 4.0, Some(5))
    );
    assert!(outline.path.starts_with('M') && outline.path.ends_with(" Z"));
    let shows: Vec<&str> = outline.animations.iter().map(|a| a.id()).collect();
    assert!(
        shows.iter().any(|id| id.ends_with(".show"))
            && shows.iter().any(|id| id.ends_with(".hide")),
        "{shows:?}"
    );
    let subject = &layers[at("Box-subject").expect("the clip's cut-out")];
    assert_eq!(
        subject.extra.get("cutoutOf"),
        Some(&json!(layers[at("Box").unwrap()].id))
    );
    assert_eq!(subject.opacity, 0.9);
    assert!(subject.src.ends_with(".webm") && subject.allow_overlap == Some(true));
    // The square fills the middle of the frame: x 100-160 of 320, y 60-120 of 180.
    let share = subject
        .extra
        .get("subjectBox")
        .and_then(Value::as_array)
        .expect("box");
    let share: Vec<f64> = share.iter().filter_map(Value::as_f64).collect();
    assert!(
        (share[0] - 0.3125).abs() < 0.03 && (share[3] - 0.667).abs() < 0.03,
        "{share:?}"
    );
    // Its shape over time: a square covering about 6% of the frame, all of its outline straight.
    let shapes = subject.extra.get("subjectShapes").and_then(Value::as_array);
    let first = shapes.and_then(|rows| rows.first()).expect("shapes");
    assert!(
        (first[1].as_f64().unwrap_or(0.0) - 0.0625).abs() < 0.02 && first[2].as_f64() > Some(0.8),
        "{shapes:?}"
    );
    // Box, then the text, then its cut-out: the text is behind the subject.
    assert!(
        at("Box") < at("Title") && at("Title") < at("Box-subject"),
        "{layers:?}"
    );
    let card_cut = &layers[at("Card-subject").expect("the picture's cut-out")];
    assert!(card_cut.src.ends_with(".png") && at("Card") < at("Card-subject"));
    assert!(at("Card-matte").is_some());
    // A move that takes a subject makes its own cut-out, shown only in its frames.
    let flash = edit(json!([
        { "op": "add_layer", "layerType": "image", "name": "Still",
          "properties": { "src": srcs[0], "x": 0, "y": 400, "width": 640, "height": 360 } },
        { "op": "move", "name": "backdrop-flash", "layer": "Still", "at": 0.3 },
    ]))
    .await;
    assert!(
        flash.ok
            && flash
                .text
                .contains("made the subject Still-subject (cut_out of Still)"),
        "{}",
        flash.text
    );
    let found = svc.store().get_project(clips).await.expect("read");
    let document = found.expect("project").document;
    let own = document.scenes[0]
        .layers
        .iter()
        .find(|l| l.name == "Still-subject");
    let own = own.expect("the move's cut-out");
    assert_eq!(own.extra.get("cutoutFor"), Some(&json!("backdrop-flash")));
}
