//! The realism half of the critic (`look {mode:"critique"}`): when something made stands in filmed
//! footage, a second packet for a second fresh critic. That critic is never told what was added,
//! or that anything was: told "this is fake", a critic finds faults in real footage too. It says
//! FILMED or ADDED first, then what gave it away.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use kino_audio_plan::shown_with_groups;
use kino_render_gpu::ffmpeg_pipe::RgbaFrameBuffer;
use kino_render_gpu::look::{CropRect, LookTile, compose_sheet, tile_size};
use kino_schema::{Animation, Document, LayerType, Scene};
use regex_lite::Regex;
use serde_json::{Value, json};

use crate::AgentService;
use crate::library::REALISM_MD;
use crate::look::{render_hidden, render_sized, render_times};
use crate::look_plan::sec;
use crate::stage_media::StageMedia;
use crate::types::AgentError;
use crate::viewer::write_packet;

/// Rounds a shot with something made in it gets; any other scene gets one.
const ROUNDS: usize = 3;
/// The small size the made things are found at, and how much a pixel must differ (of 255).
const FIND_EDGE: u32 = 240;
const DIFFERS: u8 = 24;
/// The least share of the frame that counts as something showing.
const SHOWS: f64 = 0.0005;
const CLOSE: usize = 9;
const BURNS: [&str; 3] = ["fire", "smoke", "explosion"];

/// The layers that were made and stand in footage: fire, smoke, explosions and the ones the call
/// names. Empty without footage that fills half the frame.
pub(crate) fn made(scene: &Scene, named: Option<&Value>) -> Vec<String> {
    let half = scene.width * scene.height / 2.0;
    let footage = scene.layers.iter().any(|l| {
        matches!(l.layer_type, LayerType::Video | LayerType::Image)
            && l.width * l.height >= half
            && shown_with_groups(&scene.layers, l)
    });
    if !footage {
        return Vec::new();
    }
    let names: Vec<&str> = named
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    scene
        .layers
        .iter()
        .filter(|l| shown_with_groups(&scene.layers, l))
        .filter(|l| {
            names.contains(&l.id.as_str())
                || names.contains(&l.name.as_str())
                || l.animations.iter().any(
                    |a| matches!(a, Animation::Effect(e) if BURNS.contains(&e.effect.as_str())),
                )
        })
        .map(|l| l.id.clone())
        .collect()
}

/// The layers a call named (`made:["lid"]`), or the ones the last packet was made with.
pub(crate) fn named<'a>(input: &'a Value, packets: &'a [Value]) -> Option<&'a Value> {
    input
        .get("made")
        .or_else(|| packets.last().map(|p| &p["made"]))
}

/// How many critic rounds this scene gets.
pub(crate) fn rounds(made: &[String]) -> usize {
    if made.is_empty() { 1 } else { ROUNDS }
}

/// The critic's first line taken out of its lines: (FILMED, why).
pub(crate) fn verdict(lines: &Value) -> (Value, Option<(bool, String)>) {
    let Ok(form) = Regex::new(r"(?i)^[-*\s]*(FILMED|ADDED)\**\s*[·|:-]\s*(.+?)\s*$") else {
        return (lines.clone(), None);
    };
    let list: Vec<String> = match lines {
        Value::Array(list) => list
            .iter()
            .filter_map(|l| l.as_str().map(str::to_string))
            .collect(),
        Value::String(text) => text.lines().map(str::to_string).collect(),
        _ => return (lines.clone(), None),
    };
    let mut said = None;
    let mut rest: Vec<String> = Vec::new();
    for line in list {
        match form.captures(&line) {
            Some(c) => said = Some((c[1].eq_ignore_ascii_case("filmed"), c[2].to_string())),
            None => rest.push(arrows(&line)),
        }
    }
    if rest.is_empty() && said.is_some() {
        rest.push("none".to_string());
    }
    (json!(rest), said)
}

/// "problem → change → what stays", as small models write it, in the critic's own form.
fn arrows(line: &str) -> String {
    match (line.find('→'), line.rfind('→')) {
        (Some(first), Some(last)) if first < last && !line[first..].contains(['·', '|']) => {
            format!("{}·{}", &line[..last], &line[last + '→'.len_utf8()..])
        }
        _ => line.to_string(),
    }
}

/// What the receipt says about this round beside the last one, worst news first.
pub(crate) fn compared(
    last: Option<&Value>,
    p0: usize,
    said: Option<&(bool, String)>,
    left: usize,
) -> String {
    let mut text = match said {
        Some((true, why)) => format!("\nRealism: it took the shot for filmed ({why})."),
        Some((false, why)) => format!("\nRealism: it saw that something was added ({why})."),
        None => "\nRealism: no FILMED or ADDED line. Ask the realism critic for it.".to_string(),
    };
    if let Some(last) = last {
        let before = last["lines"]
            .as_array()
            .map_or(0, |l| l.iter().filter(|l| l["level"] == "P0").count());
        if p0 > before {
            text += &format!(
                " Worse than rev {} (P0 {before}, now {p0}): look at both, look {{mode:\"compare\", rev:{}}}, and keep the better one.",
                last["rev"], last["rev"]
            );
        } else {
            text += &format!(" P0 {before} at rev {}, now {p0}.", last["rev"]);
        }
    }
    text += match (said.is_some_and(|s| s.0) && p0 == 0, left) {
        (true, _) => " Nothing serious left: show the person.",
        (false, 0) => " That was the last round: show the person, and say what is still wrong.",
        _ => " Fix the worst first, then look {mode:\"critique\"} for a new critic.",
    };
    text
}

/// Writes the second packet into `folder` and answers the prompt for the second critic. None when
/// the made things never show in the stretch.
pub(crate) async fn packet(
    svc: &AgentService,
    doc: &Arc<Document>,
    scene: &Scene,
    made: Vec<String>,
    (from, to): (f64, f64),
    folder: &Path,
) -> Result<Option<String>, AgentError> {
    let media = StageMedia::new(svc.media());
    let (doc, scene) = (Arc::clone(doc), scene.clone());
    let drawn = tokio::task::spawn_blocking(move || draw(&media, &doc, &scene, &made, from, to))
        .await
        .map_err(|e| AgentError::Internal(format!("realism pages stopped: {e}")))??;
    let Some((pages, about)) = drawn else {
        return Ok(None);
    };
    write_packet(folder, &pages, &about, "packet.txt")?;
    fs::write(folder.join("guide.md"), REALISM_MD)?;
    Ok(Some(prompt(folder, pages.len())))
}

fn prompt(folder: &Path, pages: usize) -> String {
    let at = folder.display();
    [
        format!("You look at one shot with fresh eyes. Read {at}/packet.txt and {at}/guide.md, then {at}/sheet-01.jpg to sheet-{pages:02}.jpg in order. Open nothing else, run nothing, edit nothing."),
        "Some of these shots were filmed just as you see them; in others something was added later. Nobody tells you which.".to_string(),
        "First line: FILMED · <the one thing you saw that decided it>, or ADDED · <the same>.".to_string(),
        "Then only what you can point at in a picture, one problem a line, worst first, at most 14 lines, no praise, no scores:".to_string(),
        "  P0|P1|P2 t=<seconds> · <where> · <problem> → <exact change> · <what stays>".to_string(),
        "P0 = anyone sees at once that it is not real. P1 = weakens it. P2 = polish. Go through the guide point by point, but real things are odd too: strange is not the same as fake. If nothing is wrong: none".to_string(),
    ]
    .join("\n")
}

/// Where two pictures of one size differ, as shares of the frame: (left, top, right, bottom).
fn differs(a: &RgbaFrameBuffer, b: &RgbaFrameBuffer) -> Option<[f64; 4]> {
    let (w, h) = (a.width as usize, a.height as usize);
    let (mut count, mut place) = (0usize, [w, h, 0, 0]);
    for (i, (p, q)) in a
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.data.as_chunks::<4>().0)
        .enumerate()
    {
        if (0..3).any(|c| p[c].abs_diff(q[c]) > DIFFERS) {
            let (x, y) = (i % w, i / w);
            count += 1;
            place = [
                place[0].min(x),
                place[1].min(y),
                place[2].max(x + 1),
                place[3].max(y + 1),
            ];
        }
    }
    let share = |v: usize, of: usize| v as f64 / of as f64;
    (share(count, w * h) >= SHOWS).then(|| {
        [
            share(place[0], w),
            share(place[1], h),
            share(place[2], w),
            share(place[3], h),
        ]
    })
}

/// A crop with the frame's own shape around `place`: a third to six tenths of the frame, so it is
/// always a close-up. What does not fit is cut at the top: a thing's foot, where it meets its
/// shadow, says the most.
fn close_up(place: [f64; 4], w: u32, h: u32) -> CropRect {
    let size = (place[2] - place[0]).max(place[3] - place[1]) * 1.25;
    let size = size.clamp(1.0 / 3.0, 0.6);
    let start = |a: f64, b: f64| {
        let middle = (a + b) / 2.0 - size / 2.0;
        middle.max(b + 0.04 - size).clamp(0.0, 1.0 - size)
    };
    let px = |share: f64, of: u32| (share * f64::from(of)) as u32;
    CropRect {
        x: px(
            ((place[0] + place[2] - size) / 2.0).clamp(0.0, 1.0 - size),
            w,
        ),
        y: px(start(place[1], place[3]), h),
        width: px(size, w),
        height: px(size, h),
    }
}

type Drawn = Option<(Vec<RgbaFrameBuffer>, String)>;

fn draw(
    media: &StageMedia,
    doc: &Document,
    scene: &Scene,
    made: &[String],
    from: f64,
    to: f64,
) -> Result<Drawn, AgentError> {
    let fps = doc.fps.map_or(30.0, |r| r.as_f64());
    let last = (to - 1.0 / fps).max(from);
    let places = |times: &[f64]| -> Result<Vec<Option<[f64; 4]>>, AgentError> {
        let (with, _, _) = render_times(media, doc, scene, times, FIND_EDGE, false)?;
        let without = render_hidden(media, doc, scene, times, FIND_EDGE, made)?;
        Ok(with
            .iter()
            .zip(&without)
            .map(|(a, b)| differs(a, b))
            .collect())
    };
    let count = (((last - from) * 6.0).ceil() as usize).clamp(8, 40);
    let step = (last - from) / (count - 1) as f64;
    let times: Vec<f64> = (0..count).map(|i| from + step * i as f64).collect();
    let found = places(&times)?;
    let missing = media.problems();
    if !missing.is_empty() {
        return Err(AgentError::InvalidInput(format!(
            "Not drawn: {}. A critic would judge a picture with a hole in it: fix that first, then look {{mode:\"critique\"}} again.",
            missing.join("; ")
        )));
    }
    let Some(hit) = found.iter().position(Option::is_some) else {
        return Ok(None);
    };
    // The very first frame it shows on: between that sample and the one before.
    let mut first = times[hit];
    if hit > 0 {
        let between: Vec<f64> = (1..)
            .map(|i| times[hit - 1] + f64::from(i) / fps)
            .take_while(|t| *t < times[hit] - 1e-6)
            .take(24)
            .collect();
        if let Some(i) = places(&between)?.iter().position(Option::is_some) {
            first = between[i];
        }
    }
    let frame = 1.0 / fps;
    let opening: Vec<f64> = (0..CLOSE)
        .map(|i| (first + (i as f64 - 1.0) * frame).clamp(from, last))
        .collect();
    let after = (first + CLOSE as f64 * frame).min(last);
    let later: Vec<f64> = (0..CLOSE)
        .map(|i| after + (last - after) * i as f64 / (CLOSE - 1) as f64)
        .collect();
    let whole: Vec<f64> = (0..12)
        .map(|i| {
            let start = (first - 0.2).max(from);
            start + (last - start) * f64::from(i) / 11.0
        })
        .collect();
    let early = found[hit].unwrap_or([0.0, 0.0, 1.0, 1.0]);
    // Where it is in the end says where it stands; the widest smoke does not.
    let end = found
        .iter()
        .rev()
        .flatten()
        .next()
        .copied()
        .unwrap_or(early);

    let mut pages = Vec::new();
    let mut about = vec![format!(
        "One shot, {} s. The times are in the corner of each picture.",
        sec(to - from)
    )];
    let long = scene.width.max(scene.height).min(1920.0) as u32;
    let plan = [
        (&whole, None, 4, 480, "the whole picture, over time"),
        (
            &opening,
            Some(early),
            3,
            640,
            "close, one frame after the other",
        ),
        (
            &later,
            Some(end),
            3,
            640,
            "close, over the rest of the shot",
        ),
    ];
    // One renderer, in the order of time: fire and smoke are then worked out once.
    let mut wanted: Vec<(f64, u32)> = plan
        .iter()
        .flat_map(|p| {
            p.0.iter()
                .map(|t| (*t, if p.1.is_some() { long } else { p.3 }))
        })
        .collect();
    wanted.sort_by(|a, b| a.0.total_cmp(&b.0));
    wanted.dedup();
    let frames = render_sized(media, doc, scene, &wanted)?;
    for (times, place, columns, edge, what) in plan {
        let size = if place.is_some() { long } else { edge };
        let (w, h, _) = tile_size(scene.width, scene.height, size);
        let crop = place.map(|p| close_up(p, w, h));
        let tiles: Vec<LookTile> = times
            .iter()
            .filter_map(|t| {
                let at = wanted.iter().position(|have| *have == (*t, size))?;
                Some(LookTile {
                    frame: frames[at].clone(),
                    label: format!("{t:.2}s"),
                    crop,
                })
            })
            .collect();
        let (tw, th, _) = tile_size(scene.width, scene.height, edge);
        pages.push(compose_sheet(&tiles, columns, tw, th)?);
        about.push(format!("sheet-{:02}.jpg: {what}", pages.len()));
    }
    Ok(Some((pages, about.join("\n"))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_made_things_in_footage_ask_the_second_critic() {
        let mut scene = kino_schema::create_document().scenes.remove(0);
        let fire = kino_schema::create_layer(LayerType::Rectangle);
        let named = json!([fire.name]);
        scene.layers.push(fire.clone());
        assert!(
            made(&scene, Some(&named)).is_empty(),
            "no footage behind it"
        );
        let mut clip = kino_schema::create_layer(LayerType::Video);
        (clip.width, clip.height) = (scene.width, scene.height);
        scene.layers.push(clip.clone());
        assert!(
            made(&scene, None).is_empty(),
            "a plain layer is not asked about"
        );
        let found = made(&scene, Some(&json!([fire.id])));
        assert_eq!(found, [fire.id]);
        assert_eq!((rounds(&found), rounds(&[])), (3, 1));
    }

    #[test]
    fn the_verdict_is_read_and_a_worse_round_says_so() {
        let (rest, said) = verdict(&json!([
            "**ADDED** - the pieces hang still",
            "P0 t=1 · lid · floats → let it fall · its place"
        ]));
        assert_eq!(rest.as_array().map(Vec::len), Some(1));
        assert_eq!(said, Some((false, "the pieces hang still".to_string())));
        let line = arrows("P0 t=1 · lid · floats → let it fall → its place");
        assert_eq!(line, "P0 t=1 · lid · floats → let it fall · its place");
        let last = json!({ "rev": 4, "lines": [] });
        assert!(compared(Some(&last), 1, said.as_ref(), 1).contains("Worse than rev 4"));
        let (rest, said) = verdict(&json!("FILMED · the shadow follows the rocking drum"));
        assert_eq!(rest, json!(["none"]));
        assert!(compared(None, 0, said.as_ref(), 2).contains("Nothing serious left"));
    }

    #[tokio::test]
    async fn no_critic_is_asked_about_a_picture_with_a_hole_in_it() {
        let root = std::env::temp_dir().join(format!("kino-realism-{}", uuid::Uuid::new_v4()));
        let library = kino_store::MediaLibrary::open(root.join("media")).unwrap();
        let mut doc = kino_schema::create_document();
        let scene = &mut doc.scenes[0];
        (scene.width, scene.height, scene.duration) = (64.0, 64.0, 1.0);
        let mut gone = kino_schema::create_layer(LayerType::Image);
        (gone.x, gone.y, gone.width, gone.height) = (0.0, 0.0, 64.0, 64.0);
        gone.name = "Lid".to_string();
        gone.src = "/api/media/00000000-0000-4000-8000-000000000000.png".to_string();
        let made = [gone.id.clone()];
        scene.layers = vec![gone];
        let media = StageMedia::new(&library);
        let said = draw(&media, &doc, &doc.scenes[0], &made, 0.0, 1.0)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(said.contains("Not drawn") && said.contains("Lid"), "{said}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_change_is_found_and_seen_close() {
        let plain = RgbaFrameBuffer {
            width: 40,
            height: 20,
            data: vec![0; 40 * 20 * 4],
        };
        let mut marked = plain.clone();
        for y in 10..14usize {
            for x in 30..34usize {
                marked.data[(y * 40 + x) * 4] = 200;
            }
        }
        assert_eq!(differs(&plain, &plain), None);
        let place = differs(&plain, &marked).expect("the square shows");
        assert_eq!(place, [0.75, 0.5, 0.85, 0.7]);
        let crop = close_up(place, 1920, 1080);
        assert_eq!((crop.width, crop.height), (640, 360));
        assert!(crop.x + crop.width <= 1920);
        let tall = close_up([0.3, 0.0, 0.5, 0.95], 1920, 1080);
        assert!(
            tall.y + tall.height >= 1025,
            "the foot stays in the picture"
        );
    }
}
