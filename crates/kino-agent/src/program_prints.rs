//! What a GPU program looks like, kept small, so kino can say when a new video runs one the
//! person's recent videos already used.
//!
//! A print is the program's code ids (`kino_program::code_id`, `shape_id`) and what the program
//! does to one fixed test card at four moments. Every program is drawn on the same card for the
//! same two seconds, so two prints differ only by their programs, never by the footage under them.
//! A final render keeps its programs' prints in house memory (`programs`).

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use kino_anim::PROGRAM_EFFECT;
use kino_quality::{SeenProgram, SeenProgramHow};
use kino_render_gpu::ffmpeg_pipe::RgbaFrameBuffer;
use kino_render_gpu::{GpuCompositor, RenderFrameOptions};
use kino_schema::{
    Animation, Document, EffectAnimation, Gradient, GradientStop, GradientType, LayerType, Paint,
    Scene, create_document, create_layer_with_id, create_scene_with_id,
};
use kino_store::HouseMemoryRecord;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The house memory field the prints are kept under.
pub(crate) const FIELD: &str = "programs";
/// Prints kept of one video; the rest of a video with more programs is left out.
const PRINTS_MOST: usize = 12;
/// Changes when the card or the features do, so older looks are not compared with new ones.
const CARD_VERSION: u32 = 1;
const CARD_SECONDS: f64 = 2.0;
/// The second is a twelfth of a second after the first: it holds how fast the program moves.
const CARD_TIMES: [f64; 4] = [0.4, 0.4 + 1.0 / 12.0, 1.1, 1.8];
const CARD_SIZE: (u32, u32) = (160, 90);
const CARD_GRID: (usize, usize) = (16, 9);
/// A program that changes the card less than this (0 to 1) has no look to compare.
const LOOK_LEAST: f32 = 0.004;
/// Two looks closer than this share of their own strength are one look. In
/// `the_card_tells_programs_apart` a near copy measures 0.08 and the closest two of twelve
/// different programs 0.47.
pub(crate) const LOOK_NEAR: f32 = 0.35;
/// Looks kept in memory, by code and settings.
const LOOKS_KEPT: usize = 64;

/// A frame as a small grid: each cell's mean color and how much detail it has. Two frames of the
/// same noise with another seed read the same.
pub(crate) fn features(frame: &RgbaFrameBuffer, (columns, rows): (usize, usize)) -> Vec<f32> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    let mut sums = vec![[0.0_f32; 4]; columns * rows];
    let mut counts = vec![0.0_f32; columns * rows];
    let at = |x: usize, y: usize| {
        let i = (y * w + x) * 4;
        let p = &frame.data[i..i + 3];
        [f32::from(p[0]), f32::from(p[1]), f32::from(p[2])]
    };
    for y in 0..h {
        for x in 0..w {
            let cell = y * rows / h * columns + x * columns / w;
            let here = at(x, y);
            let (right, below) = (at((x + 1).min(w - 1), y), at(x, (y + 1).min(h - 1)));
            let mut detail = 0.0;
            for c in 0..3 {
                sums[cell][c] += here[c];
                detail += (here[c] - right[c]).abs() + (here[c] - below[c]).abs();
            }
            sums[cell][3] += detail / 3.0;
            counts[cell] += 1.0;
        }
    }
    sums.iter()
        .zip(&counts)
        .flat_map(|(sum, count)| sum.map(|s| s / (255.0 * count.max(1.0))))
        .collect()
}

/// The mean difference of two feature lists, 0 to 1.
pub(crate) fn apart(a: &[f32], b: &[f32]) -> f32 {
    let sum: f32 = a.iter().zip(b).map(|(a, b)| (a - b).abs()).sum();
    sum / a.len().max(1) as f32
}

/// One program as house memory keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProgramPrint {
    pub name: String,
    pub code: String,
    pub shape: String,
    #[serde(default)]
    pub card: u32,
    /// What it changed on the card: one signed byte a feature, base64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<String>,
}

/// One past program and the video it was in.
pub(crate) struct Past {
    print: ProgramPrint,
    look: Option<Vec<i8>>,
    project: String,
}

/// A program a document runs, and where.
pub(crate) struct Used<'a> {
    pub scene: &'a str,
    pub layer: &'a str,
    pub effect: &'a EffectAnimation,
}

fn collect<'a>(animations: &'a [Animation], found: &mut Vec<&'a EffectAnimation>) {
    for animation in animations {
        match animation {
            Animation::Effect(effect)
                if effect.effect == PROGRAM_EFFECT
                    && effect.enabled != Some(false)
                    // The op `pose` writes the same code for every figure: nobody's own look.
                    && (effect.code.as_ref())
                        .is_some_and(|code| !code.starts_with(crate::pose_op::MARK)) =>
            {
                found.push(effect);
            }
            Animation::Composed(group) => collect(&group.animations, found),
            _ => {}
        }
    }
}

/// Every program on a shown layer of `doc`, first to last.
pub(crate) fn used_in(doc: &Document) -> Vec<Used<'_>> {
    let mut out = Vec::new();
    for scene in &doc.scenes {
        for layer in scene.layers.iter().filter(|l| l.visible) {
            let mut found = Vec::new();
            collect(&layer.animations, &mut found);
            out.extend(found.into_iter().map(|effect| Used {
                scene: &scene.id,
                layer: &layer.id,
                effect,
            }));
        }
    }
    out
}

/// The test card with `effect` on its words (or the bare card): dark and light color, letter
/// edges, a gradient, and one round shape behind for programs that read what is under them.
fn card_scene(id: String, effect: Option<&EffectAnimation>) -> Scene {
    let mut scene = create_scene_with_id(id);
    (scene.width, scene.height, scene.duration) = (1280.0, 720.0, CARD_SECONDS);
    scene.background = Paint::solid("#26313c");
    let mut round = create_layer_with_id(LayerType::Ellipse, "round");
    (round.x, round.y, round.width, round.height) = (700.0, 90.0, 460.0, 460.0);
    round.fill = Paint::solid("#d9683a");
    let mut words = create_layer_with_id(LayerType::Text, "words");
    (words.x, words.y, words.width, words.height) = (90.0, 110.0, 1100.0, 500.0);
    words.text = "Ragged\nQuiet 48".to_string();
    words.font_size = 220.0;
    words.font_weight = 800.0;
    let stop = |offset, color: &str| GradientStop {
        id: None,
        offset,
        color: color.to_string(),
        extra: Default::default(),
    };
    words.fill = Paint::Gradient(Gradient {
        kind: GradientType::Linear,
        angle: 60.0,
        stops: vec![stop(0.0, "#f6efe0"), stop(1.0, "#4fa3c7")],
        extra: Default::default(),
    });
    if let Some(effect) = effect {
        let mut effect = effect.clone();
        (effect.start, effect.duration) = (0.0, CARD_SECONDS);
        for layer in effect.inputs.values_mut() {
            *layer = "round".to_string();
        }
        words.animations = vec![Animation::Effect(effect)];
    }
    scene.layers = vec![round, words];
    scene
}

fn draw_card(
    compositor: &mut GpuCompositor,
    effect: Option<&EffectAnimation>,
) -> Result<Vec<f32>, String> {
    let mut doc = create_document();
    doc.scenes = vec![card_scene("card".to_string(), effect)];
    let (w, h) = CARD_SIZE;
    let options = RenderFrameOptions {
        width: Some(w),
        height: Some(h),
        ..RenderFrameOptions::default()
    };
    let mut out = Vec::new();
    for time in CARD_TIMES {
        let data = compositor
            .render_frame_rgba(&doc, "card", time, &options, None)
            .map_err(|e| e.to_string())?;
        let frame = RgbaFrameBuffer::new(w, h, data).map_err(|e| e.to_string())?;
        out.extend(features(&frame, CARD_GRID));
    }
    Ok(out)
}

/// What each effect does to the card. `None`: it changes nothing kino can see there. The bare
/// card is drawn once a process and the last 64 looks are kept by code and settings.
pub(crate) fn looks(
    compositor: &mut GpuCompositor,
    effects: &[&EffectAnimation],
) -> Result<Vec<Option<Vec<i8>>>, String> {
    type Kept = VecDeque<(String, Option<Vec<i8>>)>;
    static BARE: Mutex<Option<Vec<f32>>> = Mutex::new(None);
    static KEPT: Mutex<Kept> = Mutex::new(VecDeque::new());
    let mut out = Vec::with_capacity(effects.len());
    for effect in effects {
        let key = json!([effect.code, effect.from, effect.to, effect.easing]).to_string();
        let known = {
            let kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
            kept.iter().find(|(k, _)| *k == key).map(|(_, l)| l.clone())
        };
        if let Some(look) = known {
            out.push(look);
            continue;
        }
        let bare = {
            let mut bare = BARE.lock().unwrap_or_else(PoisonError::into_inner);
            match &*bare {
                Some(card) => card.clone(),
                None => bare.insert(draw_card(compositor, None)?).clone(),
            }
        };
        let drawn = draw_card(compositor, Some(effect))?;
        let look = (apart(&drawn, &bare) >= LOOK_LEAST).then(|| {
            drawn
                .iter()
                .zip(&bare)
                .map(|(a, b)| ((a - b) * 127.0).round().clamp(-127.0, 127.0) as i8)
                .collect::<Vec<i8>>()
        });
        let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.len() >= LOOKS_KEPT {
            kept.pop_front();
        }
        kept.push_back((key, look.clone()));
        out.push(look);
    }
    Ok(out)
}

/// How far apart two looks are, as a share of the stronger one: 0 is the same, about 1 is
/// nothing in common.
pub(crate) fn look_distance(a: &[i8], b: &[i8]) -> f32 {
    let mean = |values: &mut dyn Iterator<Item = i32>| values.map(|v| v as f32).sum::<f32>();
    let own = |look: &[i8]| mean(&mut look.iter().map(|v| i32::from(*v).abs()));
    let between = mean(
        &mut a
            .iter()
            .zip(b)
            .map(|(a, b)| (i32::from(*a) - i32::from(*b)).abs()),
    );
    between / own(a).max(own(b)).max(1.0)
}

fn print_of(effect: &EffectAnimation, look: Option<&[i8]>) -> ProgramPrint {
    let code = effect.code.as_deref().unwrap_or_default();
    ProgramPrint {
        name: effect.name.clone(),
        code: kino_program::code_id(code),
        shape: kino_program::shape_id(code),
        card: CARD_VERSION,
        look: look.map(|look| STANDARD.encode(look.iter().map(|v| *v as u8).collect::<Vec<u8>>())),
    }
}

/// The prints a finished video keeps: each of its programs once. `None` without a program.
/// Without a GPU the code ids are kept alone.
pub(crate) fn prints_of(
    doc: &Document,
    compositor: impl FnOnce() -> Option<GpuCompositor>,
) -> Option<Value> {
    let mut effects: Vec<&EffectAnimation> = Vec::new();
    for used in used_in(doc) {
        let same = |e: &&EffectAnimation| e.code == used.effect.code && e.to == used.effect.to;
        if effects.len() < PRINTS_MOST && !effects.iter().any(same) {
            effects.push(used.effect);
        }
    }
    if effects.is_empty() {
        return None;
    }
    let drawn = compositor()
        .and_then(|mut comp| looks(&mut comp, &effects).ok())
        .unwrap_or_else(|| vec![None; effects.len()]);
    let prints: Vec<ProgramPrint> = effects
        .iter()
        .zip(&drawn)
        .map(|(effect, look)| print_of(effect, look.as_deref()))
        .collect();
    serde_json::to_value(prints).ok()
}

/// The programs of the person's recent videos, newest first.
pub(crate) fn past(house: &[HouseMemoryRecord]) -> Vec<Past> {
    crate::direction_lock::sort_house_newest_first(house)
        .into_iter()
        .take(crate::render::RECENT_HOUSE_RECALL_WINDOW)
        .flat_map(|record| {
            let prints = record
                .extra
                .get(FIELD)
                .and_then(|v| serde_json::from_value::<Vec<ProgramPrint>>(v.clone()).ok())
                .unwrap_or_default();
            prints.into_iter().map(|print| Past {
                look: print
                    .look
                    .as_ref()
                    .filter(|_| print.card == CARD_VERSION)
                    .and_then(|b64| STANDARD.decode(b64).ok())
                    .map(|bytes| bytes.into_iter().map(|b| b as i8).collect()),
                print,
                project: record.name.clone(),
            })
        })
        .collect()
}

pub(crate) fn any_look(past: &[Past]) -> bool {
    past.iter().any(|p| p.look.is_some())
}

/// The past program `effect` repeats, and how: its code, its code with other numbers, or (given
/// its look) nearly what it draws.
pub(crate) fn seen<'a>(
    past: &'a [Past],
    effect: &EffectAnimation,
    look: Option<&[i8]>,
) -> Option<(SeenProgramHow, &'a str, &'a str)> {
    let code = effect.code.as_deref()?;
    let (id, shape) = (kino_program::code_id(code), kino_program::shape_id(code));
    let named = |how, p: &'a Past| (how, p.print.name.as_str(), p.project.as_str());
    if let Some(p) = past.iter().find(|p| p.print.code == id) {
        return Some(named(SeenProgramHow::SameCode, p));
    }
    if let Some(p) = past.iter().find(|p| p.print.shape == shape) {
        return Some(named(SeenProgramHow::OtherNumbers, p));
    }
    let look = look?;
    past.iter()
        .filter_map(|p| Some((look_distance(look, p.look.as_deref()?), p)))
        .filter(|(distance, _)| *distance < LOOK_NEAR)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, p)| named(SeenProgramHow::LooksClose, p))
}

/// The programs of `doc` that recent videos used. With `compositor`, also those that only look
/// like one; without it, only the code is compared.
pub(crate) fn seen_programs(
    doc: &Document,
    house: &[HouseMemoryRecord],
    compositor: Option<&dyn Fn() -> Option<GpuCompositor>>,
) -> Vec<SeenProgram> {
    let used = used_in(doc);
    if used.is_empty() {
        return Vec::new();
    }
    let past = past(house);
    if past.is_empty() {
        return Vec::new();
    }
    let effects: Vec<&EffectAnimation> = used.iter().map(|u| u.effect).collect();
    let drawn = compositor
        .filter(|_| any_look(&past))
        .and_then(|make| looks(&mut make()?, &effects).ok())
        .unwrap_or_else(|| vec![None; effects.len()]);
    used.iter()
        .zip(&drawn)
        .filter_map(|(used, look)| {
            let (how, name, project) = seen(&past, used.effect, look.as_deref())?;
            Some(SeenProgram {
                scene_id: used.scene.to_string(),
                layer_id: used.layer.to_string(),
                name: used.effect.name.clone(),
                how,
                past_name: name.to_string(),
                project: project.to_string(),
            })
        })
        .collect()
}
