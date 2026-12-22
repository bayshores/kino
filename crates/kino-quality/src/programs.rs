//! What a scene's GPU programs do, measured on rendered pictures. A program can be anything, so its
//! name and code say nothing: small frames are drawn with it on and off, and a run of tiny frames
//! at the output rate shows whether the picture moves or flashes.
//!
//! Only a scene with a program pays. The answers ([`ProgramReport`]) go on the check view, where
//! the program rules, `flashing`, `held_static` and `void_text_monologue` read them.

use std::collections::BTreeSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex};

use kino_anim::{PROGRAM_EFFECT, animation_tree_entries};
use kino_schema::{Animation, Document, LayerType, Scene};

use crate::check_view::{CheckView, CheckViewOptions, ViewItem, create_check_view};
use crate::drawn_cuts::{MOST_FILLED, cuts_in, drawn_at, missing};
use crate::flashing::{Cells, Flashes, flashes_in, swing};
use crate::kept_pictures::{Kept, KeptPictures, PictureShelf};
use crate::pixels::{
    FLASH_FINE, FLASH_WIDTH, FlashSpan, FrameProvider, RenderFrameRequest, RgbaFrame, scaled_dims,
};
use crate::rules::motion::still_motion_at;
use crate::types::{CheckContext, QualityError, ViewEffect};

/// Width of the pictures compared with a program on and off.
const COMPARE_WIDTH: u32 = 320;
/// A channel has to differ by more than this many levels (of 255) to count as changed: drawing a
/// layer through a program that returns it untouched stays within 4.
const CHANGED_LEVELS: u8 = 12;
/// Changed pixels that count as a changed picture.
const CHANGED_PIXELS: usize = 4;
/// Pictures of the whole scene kept while programs are compared: about 0.2 MB each.
const KEPT_WHOLE: usize = 48;
/// Moments tried after the first three before a program is said to change nothing.
const MORE_MOMENTS: usize = 9;
/// Tiny frames drawn at the output rate: a minute at 30 fps. A longer span is read in windows, and
/// what flashes between them is not found.
const MOST_FRAMES: usize = 1800;
/// The share of a flashing place's changes of light that is a program's own when it goes with it.
const OWN_SWING: f64 = 0.2;
/// Seconds in one of those windows: a second to count flashes in, and room for its edges.
const WINDOW_SECONDS: f64 = 1.2;
/// Width of the pictures the letters a program prints are measured in.
const LETTERS_WIDTH: u32 = 640;
/// Moments they are measured at: every half second of the opening, and as many spread over the rest.
const LETTER_MOMENTS: usize = 16;
const OPENING: f64 = 3.0;
/// A letter's drawn height over its type size: between small letters (0.52) and capitals (0.72).
const LETTER_OF_SIZE: f64 = 0.65;
/// Seconds between two frames compared for motion (`script_motion.rs` says why 0.45).
const MOTION_STEP: f64 = 0.45;
/// `script_frames`' bar for a changed picture: 0.5% of the pixels, moved over 24 levels.
pub(crate) const MOVED_LEVELS: u8 = 24;
const MOVED_SHARE: f64 = 0.005;
/// So does a small mark: pixels that touch each other, on this share of the picture (a ball of 50 px
/// in a frame 1920 px wide), where grain and shimmer change pixels here and there.
const MARK_SHARE: f64 = 0.0007;
/// So does light that comes and goes: [`CHANGED_LEVELS`] on this share of the picture.
const LIT_SHARE: f64 = 0.05;
/// Width at which a flash seen in smaller pictures has to show too: texture finer than their pixels
/// flickers in them and not in the film.
const PROOF_WIDTH: u32 = 1280;

/// What one program cost on the GPU in one frame. Other layers and earlier frames it reads are not
/// in it.
#[derive(Debug, Clone, PartialEq)]
pub struct ProgramTime {
    pub effect: String,
    /// All the steps its state moved.
    pub step_ms: f64,
    pub draw_ms: f64,
}

/// A frame over this many ms of GPU time makes a preview stutter and an export crawl.
pub(crate) const SLOW_FRAME_MS: f64 = 100.0;

/// What one played frame of a program costs at the scene's own size, in ms.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProgramCost {
    pub step_ms: f64,
    pub draw_ms: f64,
}

impl ProgramCost {
    pub fn total(&self) -> f64 {
        self.step_ms + self.draw_ms
    }
}

/// One program, as measured.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProgramFacts {
    pub item_id: String,
    pub animation_id: String,
    pub name: String,
    /// The first moment it did not run, and why.
    pub error: Option<(f64, String)>,
    /// Per compared moment: the time, the share of the picture it changes, and the share it fills
    /// with something other than one flat color.
    pub moments: Vec<(f64, f64, f64)>,
    /// Per compared moment of a program with loops: the time, and the share of the picture where
    /// they ran out of turns.
    pub cut: Vec<(f64, f64)>,
    /// The same for a drawn place: where its rays ran out of steps.
    pub short: Vec<(f64, f64)>,
    pub cost: Option<ProgramCost>,
}

impl ProgramFacts {
    pub fn changes_picture(&self) -> bool {
        self.moments.iter().any(|moment| moment.1 > 0.0)
    }
}

/// Every answer about one scene's programs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProgramReport {
    pub programs: Vec<ProgramFacts>,
    /// Stretches where the picture moved while nothing but a program could be moving it.
    pub moving: Vec<(f64, f64)>,
    /// Every stretch with more flashes a second than allowed, gone when the programs are off.
    pub flashes: Vec<FlashSpan>,
    /// Where the drawn picture becomes another one and no other layer's timing says so, in seconds.
    pub cuts: Vec<f64>,
    /// How much the picture changes from step to step ([`DrawnPace::changed`]).
    pub changed: Vec<(f64, f64, f64)>,
    /// Where a program draws the picture, the share of it that is not one flat color, from step to
    /// step.
    pub fills: Vec<(f64, f64)>,
    /// The type size of the words the programs print from hidden texts, as drawn: per measured
    /// moment the time and the share of the frame's height, 0 while none show.
    pub letters: Vec<(f64, f64)>,
    /// Why some pictures could not be drawn, for a reason other than a program's own error.
    pub unchecked: Option<String>,
    /// Seconds a program is on, and how many of them were read at the output rate.
    pub seconds: (f64, f64),
}

/// Kept reports, and the pace alone for those who ask no more: the newest [`ProbeStore::MOST`] of
/// each, the oldest out first.
#[derive(Default)]
pub struct ProbeStore {
    kept: Mutex<Vec<(u64, Arc<ProgramReport>)>>,
    paces: Mutex<Vec<(u64, DrawnPace)>>,
}

fn kept_at<T: Clone>(list: &Mutex<Vec<(u64, T)>>, key: u64) -> Option<T> {
    let kept = list.lock().ok()?;
    let found = kept.iter().find(|(at, _)| *at == key);
    found.map(|(_, value)| value.clone())
}

fn keep_at<T>(list: &Mutex<Vec<(u64, T)>>, key: u64, value: T) {
    if let Ok(mut kept) = list.lock() {
        kept.retain(|(at, _)| *at != key);
        kept.push((key, value));
        let over = kept.len().saturating_sub(ProbeStore::MOST);
        kept.drain(..over);
    }
}

impl ProbeStore {
    pub const MOST: usize = 32;

    pub const fn new() -> Self {
        Self {
            kept: Mutex::new(Vec::new()),
            paces: Mutex::new(Vec::new()),
        }
    }
}

fn effects_of(view: &CheckView) -> impl Iterator<Item = &ViewEffect> {
    view.effects
        .iter()
        .filter(|effect| effect.effect == PROGRAM_EFFECT)
}

/// Whether a scene draws any program, its components' scenes included.
pub fn has_program(document: &Document, scene: &Scene) -> bool {
    let runs = |scene: &Scene| {
        scene
            .layers
            .iter()
            .map(|layer| &layer.animations)
            .chain(std::iter::once(&scene.background_animations))
            .filter_map(|list| animation_tree_entries(list, true, false).ok())
            .flatten()
            .any(|entry| {
                matches!(&entry.animation, Animation::Effect(e) if e.effect == PROGRAM_EFFECT)
            })
    };
    let parts = scene
        .layers
        .iter()
        .any(|layer| layer.layer_type == LayerType::Component);
    runs(scene) || (parts && document.scenes.iter().any(runs))
}

/// Each layer with a program beside each layer that program reads.
pub(crate) fn inputs_of(scene: &Scene) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for layer in &scene.layers {
        for entry in animation_tree_entries(&layer.animations, true, false).unwrap_or_default() {
            if let Animation::Effect(effect) = &entry.animation {
                found.extend(
                    effect
                        .inputs
                        .values()
                        .map(|id| (layer.id.clone(), id.clone())),
                );
            }
        }
    }
    found
}

/// Each layer whose program draws lettering, beside the text it draws: a text it reads, alone or in
/// a group, or one that a layer it reads draws.
pub fn printed_texts(scene: &Scene) -> Vec<(String, String)> {
    let inputs = inputs_of(scene);
    let mut found = Vec::new();
    for reader in inputs
        .iter()
        .map(|(reader, _)| reader)
        .collect::<BTreeSet<_>>()
    {
        let mut open = vec![reader.as_str()];
        let mut seen = BTreeSet::new();
        while let Some(id) = open.pop() {
            for (_, read) in inputs.iter().filter(|(by, _)| by == id) {
                let parts = (scene.layers.iter())
                    .filter(|one| one.id == *read || one.parent_id.as_ref() == Some(read));
                for part in parts.filter(|part| seen.insert(part.id.as_str())) {
                    if part.layer_type == LayerType::Text && !part.text.trim().is_empty() {
                        found.push((reader.clone(), part.id.clone()));
                    }
                    open.push(&part.id);
                }
            }
        }
    }
    found
}

/// The words one program draws, from text layers it reads that show no words of their own.
#[derive(Debug, Clone, PartialEq)]
pub struct ProgramPrint {
    pub program: String,
    /// The text layers.
    pub texts: Vec<String>,
}

/// One entry for each program that draws words no visible text layer shows.
pub(crate) fn program_prints(scene: &Scene) -> Vec<ProgramPrint> {
    let find = |id: &str| scene.layers.iter().find(|layer| layer.id == id);
    let hidden = |layer: &kino_schema::Layer| {
        !layer.visible
            || (layer.parent_id.as_deref())
                .and_then(find)
                .is_some_and(|group| !group.visible)
    };
    let mut prints: Vec<ProgramPrint> = Vec::new();
    for (program, text) in printed_texts(scene) {
        if !find(&text).is_some_and(hidden) {
            continue;
        }
        match prints.iter_mut().find(|print| print.program == program) {
            Some(print) => print.texts.push(text),
            None => prints.push(ProgramPrint {
                program,
                texts: vec![text],
            }),
        }
    }
    prints
}

/// The share of the picture a program changes near a time: its compared moment nearest to it.
pub(crate) fn changes_near(view: &CheckView, effect: &ViewEffect, time: f64) -> Option<f64> {
    let report = view.programs.as_ref()?;
    let facts = (report.programs.iter())
        .find(|facts| Some(&facts.animation_id) == effect.animation_id.as_ref())?;
    let nearest =
        (facts.moments.iter()).min_by(|a, b| (a.0 - time).abs().total_cmp(&(b.0 - time).abs()))?;
    Some(nearest.1)
}

/// The type size of the words programs print near a time, as a share of the frame's height;
/// `None` when they print none or it was not measured.
pub(crate) fn letters_near(view: &CheckView, time: f64) -> Option<f64> {
    let letters = &view.programs.as_ref()?.letters;
    let nearest =
        (letters.iter()).min_by(|a, b| (a.0 - time).abs().total_cmp(&(b.0 - time).abs()))?;
    Some(nearest.1)
}

/// Whether the program on `item` shows words of a hidden text near a time. Undrawn programs do,
/// as in [`moves_at`].
pub(crate) fn prints_at(view: &CheckView, item: &ViewItem, time: f64) -> bool {
    view.program_prints
        .iter()
        .any(|print| print.program == item.id)
        && letters_near(view, time).is_none_or(|size| size > 0.0)
}

/// Whether the program is on the picture at a time (its first and last frames may hold).
fn on_at(effect: &ViewEffect, time: f64) -> bool {
    (effect.hold_before || time >= effect.start) && (effect.hold_after || time < effect.end)
}

/// Whether a program on `item` itself is on at a sample.
pub(crate) fn on_item(view: &CheckView, item: &ViewItem, index: usize) -> bool {
    effects_of(view).any(|effect| effect.item_id == item.id && on_at(effect, view.times[index]))
}

/// Whether a program moves the picture through `item` at a sample. Undrawn programs count as
/// moving: a check without pixels cannot say they stand still.
pub fn moves_at(view: &CheckView, item: &ViewItem, index: usize) -> bool {
    if item.samples.opacity[index] < 0.05 || !on_item(view, item, index) {
        return false;
    }
    let time = view.times[index];
    match &view.programs {
        Some(report) => report
            .moving
            .iter()
            .any(|(from, to)| time > *from && time <= *to),
        None => true,
    }
}

/// Whether a picture that moves, drawn by a program on at least `share` of the frame, plays at a
/// sample, as a clip does: much of it changes, or it is the program's own picture and something in
/// it moves. Undrawn programs count, as in [`moves_at`].
pub(crate) fn plays_at(view: &CheckView, index: usize, share: f64) -> bool {
    let time = view.times[index];
    let changes = match &view.programs {
        Some(report) => (report.changed.iter())
            .any(|(from, to, by)| time > *from && time <= *to && DrawnPace::moves(*by)),
        None => true,
    };
    let own = |item: &ViewItem| {
        effects_of(view).any(|effect| {
            effect.item_id == item.id
                && on_at(effect, time)
                && changes_near(view, effect, time).is_some_and(|painted| painted >= share)
        })
    };
    view.items.iter().any(|item| {
        item.samples.opacity[index] >= 0.45
            && view.frame_share(view.visible_box_at(item, index)) >= share
            && moves_at(view, item, index)
            && (changes || own(item))
    })
}

/// Whether a program fills at least `share` of the picture with more than a flat color at a
/// sample. Undrawn programs count, as in [`moves_at`]. The compared moments are few, so the tiny
/// frames of a picture a program draws are read too, and never across a cut.
pub fn fills_at(view: &CheckView, index: usize, share: f64) -> bool {
    let time = view.times[index];
    effects_of(view).any(|effect| {
        let shown = view
            .item_by_id(&effect.item_id)
            .is_some_and(|item| item.samples.opacity[index] >= 0.45);
        if !shown || !on_at(effect, time) {
            return false;
        }
        let Some(report) = &view.programs else {
            return true;
        };
        let look = |at: f64| report.cuts.partition_point(|cut| *cut <= at + 1e-6);
        let near = |a: f64, b: f64| (a - time).abs().total_cmp(&(b - time).abs());
        let moments = (report.programs.iter())
            .filter(|facts| Some(&facts.animation_id) == effect.animation_id.as_ref())
            .flat_map(|facts| facts.moments.iter().map(|moment| (moment.0, moment.2)));
        let moments: Vec<(f64, f64)> = moments.collect();
        (moments.iter().chain(&report.fills))
            .filter(|(at, _)| look(*at) == look(time))
            .min_by(|a, b| near(a.0, b.0))
            .or_else(|| moments.iter().min_by(|a, b| near(a.0, b.0)))
            .is_some_and(|(_, filled)| *filled >= share)
    })
}

/// Whether a program on `item` or on a group it is in shows what lies under it at a sample, so the
/// layer hides nothing for certain, however solid its box is.
pub(crate) fn see_through(view: &CheckView, item: &ViewItem, index: usize) -> bool {
    let mut open = effects_of(view)
        .filter(|effect| effect.see_through && on_at(effect, view.times[index]))
        .peekable();
    if open.peek().is_none() {
        return false;
    }
    let chain = view.chain_of(item);
    open.any(|effect| chain.iter().any(|up| up.id == effect.item_id))
}

/// Whether a program on `item` or on a group it is in is on at a sample.
pub(crate) fn over(view: &CheckView, item: &ViewItem, index: usize) -> bool {
    let chain = view.chain_of(item);
    chain.into_iter().any(|up| on_item(view, up, index))
}

/// Ids of the programs that can change how a text looks at a sample: on the text, on a group it is
/// in, or on a layer above it.
pub(crate) fn touching(view: &CheckView, text: &ViewItem, index: usize) -> bool {
    let chain = view.chain_of(text);
    effects_of(view).any(|effect| {
        on_at(effect, view.times[index])
            && view.item_by_id(&effect.item_id).is_some_and(|item| {
                chain.iter().any(|up| up.id == item.id)
                    || (item.z > text.z && item.samples.opacity[index] >= 0.05)
            })
    })
}

/// Animation ids of every program in the scene.
pub(crate) fn ids(view: &CheckView) -> Vec<String> {
    let found: BTreeSet<String> = effects_of(view)
        .filter_map(|effect| effect.animation_id.clone())
        .collect();
    found.into_iter().collect()
}

/// The note a check without pixels carries for a scene with programs.
pub(crate) fn note(view: &CheckView) -> Option<String> {
    effects_of(view).next()?;
    match &view.programs {
        None => Some(
            "programs were not drawn: whether they run, show, move or flash is unknown until a check with pixels."
                .to_string(),
        ),
        Some(report) if report.seconds.1 + 0.05 < report.seconds.0 => Some(format!(
            "programs were read for flashing in {:.1} of their {:.1} s, in windows spread evenly.",
            report.seconds.1, report.seconds.0
        )),
        Some(_) => None,
    }
}

/// Draws the scene, leaving out each program that turns out broken and noting it.
struct Probe<'a> {
    view: &'a CheckView,
    provider: &'a dyn FrameProvider,
    programs: Vec<ProgramFacts>,
    broken: Vec<String>,
    unchecked: Option<String>,
    /// The width of each picture drawn, and what a program cost in it.
    times: Vec<(u32, ProgramTime)>,
    /// The newest pictures of the whole scene at the comparing width: programs that play at the
    /// same time are compared at the same moments. Kept to [`KEPT_WHOLE`], the oldest out first.
    whole: Vec<(u64, RgbaFrame)>,
    /// Text layers whose letters the pictures leave out.
    blank: Vec<String>,
    kept: Option<KeptPictures<'a>>,
}

impl<'a> Probe<'a> {
    fn new(
        view: &'a CheckView,
        provider: &'a dyn FrameProvider,
        effects: &[&ViewEffect],
        kept: Option<KeptPictures<'a>>,
    ) -> Self {
        let programs = effects.iter().map(|effect| ProgramFacts {
            item_id: effect.item_id.clone(),
            animation_id: effect.animation_id.clone().unwrap_or_default(),
            name: effect.name.clone().unwrap_or_default(),
            ..ProgramFacts::default()
        });
        Self {
            view,
            provider,
            programs: programs.collect(),
            broken: Vec::new(),
            unchecked: None,
            times: Vec::new(),
            whole: Vec::new(),
            blank: Vec::new(),
            kept,
        }
    }

    /// Tiny frames of the whole scene, in order, up to the first that cannot be drawn.
    fn draw_ticks(&mut self, ticks: BTreeSet<usize>, rate: f64) -> Vec<(usize, RgbaFrame)> {
        let mut frames = Vec::with_capacity(ticks.len());
        for tick in ticks {
            if self.unchecked.is_some() {
                break;
            }
            if let Some(frame) = self.draw(tick as f64 / rate, FLASH_WIDTH, &[]) {
                frames.push((tick, frame));
            }
        }
        frames
    }

    fn draw(&mut self, time: f64, width: u32, without: &[String]) -> Option<RgbaFrame> {
        self.draw_showing(time, width, without, &[])
    }

    /// The name [`KeptPictures`] knows a picture by, the broken programs left out.
    fn name_of(&self, time: f64, width: u32, without: &[String], cut: &[String]) -> Option<u64> {
        let skip: Vec<String> = without.iter().chain(&self.broken).cloned().collect();
        let size = scaled_dims(self.view, width);
        Some(self.kept.as_ref()?.name(time, size, &skip, cut))
    }

    /// The light of the picture's cells: all that is asked of the larger pictures flashes are
    /// proved in, and far less to keep.
    fn light(&mut self, time: f64, width: u32, without: &[String]) -> Option<Cells> {
        let name = self.name_of(time, width, without, &[]);
        if let (Some(name), Some(kept)) = (name, &mut self.kept)
            && let Some(Kept::Light(cells)) = kept.get(name)
        {
            return Some(cells);
        }
        let broken = self.broken.len();
        let cells = Cells::of(&self.draw_new(time, width, without, &[])?);
        if let (Some(name), Some(kept)) = (name, &mut self.kept)
            && self.broken.len() == broken
        {
            kept.put(name, Kept::Light(cells.clone()));
        }
        Some(cells)
    }

    /// The type size of the letters of `texts` as drawn, as a share of the frame's height.
    fn letters(&mut self, time: f64, texts: &[String]) -> Option<f64> {
        let name = (self.name_of(time, LETTERS_WIDTH, &[], &[])).map(|name| {
            let mut hash = DefaultHasher::new();
            (name, "letters", texts).hash(&mut hash);
            hash.finish()
        });
        if let (Some(name), Some(kept)) = (name, &mut self.kept)
            && let Some(Kept::Light(cells)) = kept.get(name)
        {
            return cells.light.first().map(|size| f64::from(*size));
        }
        let broken = self.broken.len();
        let with = self.draw_new(time, LETTERS_WIDTH, &[], &[])?;
        self.blank = texts.to_vec();
        let without = self.draw_new(time, LETTERS_WIDTH, &[], &[]);
        self.blank.clear();
        let size = letter_height(&with, &without?) as f64 / LETTER_OF_SIZE;
        let size = size / f64::from(with.height.max(1));
        if let (Some(name), Some(kept)) = (name, &mut self.kept)
            && self.broken.len() == broken
        {
            // One number is all there is to keep.
            let light = vec![size as f32];
            let (cols, rows) = (1, 1);
            kept.put(name, Kept::Light(Cells { cols, rows, light }));
        }
        Some(size)
    }

    /// The whole scene at the comparing width.
    fn draw_whole(&mut self, time: f64) -> Option<RgbaFrame> {
        if let Some((_, frame)) = self.whole.iter().find(|(at, _)| *at == time.to_bits()) {
            return Some(frame.clone());
        }
        let broken = self.broken.len();
        let frame = self.draw(time, COMPARE_WIDTH, &[])?;
        if self.broken.len() > broken {
            self.whole.clear();
        }
        if self.whole.len() == KEPT_WHOLE {
            self.whole.remove(0);
        }
        self.whole.push((time.to_bits(), frame.clone()));
        Some(frame)
    }

    /// As [`Probe::draw`], with the pixels where `cut` programs ran out of loop turns in magenta.
    fn draw_showing(
        &mut self,
        time: f64,
        width: u32,
        without: &[String],
        cut: &[String],
    ) -> Option<RgbaFrame> {
        let name = self.name_of(time, width, without, cut);
        if let (Some(name), Some(kept)) = (name, &mut self.kept)
            && let Some(Kept::Picture(frame, times)) = kept.get(name)
        {
            self.times.extend(times.into_iter().map(|t| (width, t)));
            return Some(frame);
        }
        let (broken, before) = (self.broken.len(), self.times.len());
        let frame = self.draw_new(time, width, without, cut)?;
        if let (Some(name), Some(kept)) = (name, &mut self.kept)
            && self.broken.len() == broken
        {
            let times = self.times[before..].iter().map(|(_, t)| t.clone());
            kept.put(name, Kept::Picture(frame.clone(), times.collect()));
        }
        Some(frame)
    }

    /// Draws a picture, kept or not.
    fn draw_new(
        &mut self,
        time: f64,
        width: u32,
        without: &[String],
        cut: &[String],
    ) -> Option<RgbaFrame> {
        let (width, height) = scaled_dims(self.view, width);
        // Each turn leaves out one more program, so this ends.
        for _ in 0..=self.programs.len() {
            let request = RenderFrameRequest {
                width,
                height,
                no_grain: true,
                skip_effects: without.iter().chain(&self.broken).cloned().collect(),
                show_cut: cut.to_vec(),
                blank_text: self.blank.clone(),
                ..RenderFrameRequest::default()
            };
            let why =
                match self
                    .provider
                    .render_rgba_with_options(&self.view.scene_id, time, &request)
                {
                    Ok(frame) => {
                        let times = self.provider.program_times();
                        self.times.extend(times.into_iter().map(|t| (width, t)));
                        return Some(frame);
                    }
                    Err(why) => why,
                };
            if let QualityError::Program {
                effect, message, ..
            } = &why
                && !self.broken.contains(effect)
            {
                let mut known = false;
                for facts in &mut self.programs {
                    if facts.animation_id == *effect {
                        facts
                            .error
                            .get_or_insert_with(|| (time, message.trim().to_string()));
                        known = true;
                    }
                }
                if known {
                    self.broken.push(effect.clone());
                    continue;
                }
            }
            self.unchecked
                .get_or_insert_with(|| format!("at {time:.2} s: {why}"));
            return None;
        }
        None
    }
}

/// What a program costs a frame at the scene's size, from the two sizes it was drawn at: a line
/// through both keeps what does not grow with the picture (dots, corners) apart from what does.
/// The quickest draw counts, since anything else the GPU was doing only adds time. The state has its
/// own size and the tiny frames play in order, so the middle one's steps count as they are.
fn cost_of(view: &CheckView, times: &[(u32, ProgramTime)], effect: &str) -> Option<ProgramCost> {
    let sorted = |width: u32, of: fn(&ProgramTime) -> f64| {
        let own = times
            .iter()
            .filter(|t| t.0 == width && t.1.effect == effect);
        let mut own: Vec<f64> = own.map(|t| of(&t.1)).collect();
        own.sort_by(f64::total_cmp);
        own
    };
    let pixels = |width: u32| {
        let (w, h) = scaled_dims(view, width);
        f64::from(w) * f64::from(h)
    };
    let (tiny, small) = (pixels(FLASH_WIDTH), pixels(COMPARE_WIDTH));
    let quickest = |width: u32| sorted(width, |t| t.draw_ms).first().copied();
    let (at_tiny, at_small) = (quickest(FLASH_WIDTH)?, quickest(COMPARE_WIDTH)?);
    let slope = ((at_small - at_tiny) / (small - tiny).max(1.0)).max(0.0);
    let steps = sorted(FLASH_WIDTH, |t| t.step_ms);
    Some(ProgramCost {
        step_ms: *steps.get(steps.len() / 2)?,
        draw_ms: at_small + slope * (view.width * view.height - small).max(0.0),
    })
}

/// A cost read from small pictures is a guess, and other work on the GPU makes it a wild one. Before
/// a program is called slow it is drawn at the scene's own size, up to three times: the quickest
/// draw is what it costs.
fn confirm(probe: &mut Probe<'_>, at: usize, cost: &mut ProgramCost) {
    let facts = &probe.programs[at];
    let (effect, moments) = (facts.animation_id.clone(), facts.moments.clone());
    let Some(moment) = moments.get(moments.len() / 2) else {
        return;
    };
    let mut quickest = f64::INFINITY;
    for _ in 0..3 {
        let before = probe.times.len();
        if probe
            .draw_new(moment.0, probe.view.width.round() as u32, &[], &[])
            .is_none()
        {
            break;
        }
        let own = probe.times[before..].iter().find(|t| t.1.effect == effect);
        quickest = own.map_or(quickest, |t| quickest.min(t.1.draw_ms));
        if cost.step_ms + quickest <= SLOW_FRAME_MS {
            break;
        }
    }
    if quickest.is_finite() {
        cost.draw_ms = quickest;
    }
}

pub(crate) fn apart(a: &RgbaFrame, b: &RgbaFrame, levels: u8) -> Vec<usize> {
    a.pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.pixels.as_chunks::<4>().0)
        .enumerate()
        .filter(|(_, (p, q))| (0..3).any(|c| p[c].abs_diff(q[c]) > levels))
        .map(|(at, _)| at)
        .collect()
}

/// Whether a person sees something move or change between two tiny frames.
fn seen_to_move(before: &RgbaFrame, after: &RgbaFrame) -> bool {
    let count = after.pixels.len() as f64 / 4.0;
    let moved = apart(before, after, MOVED_LEVELS);
    moved.len() as f64 >= (MOVED_SHARE * count).max(1.0)
        || largest_patch(&moved, after.width as usize) as f64 >= (MARK_SHARE * count).max(3.0)
        || apart(before, after, CHANGED_LEVELS).len() as f64 >= LIT_SHARE * count
}

/// The most of the pixels `at` (in order) that touch each other, corners too.
fn largest_patch(at: &[usize], width: usize) -> usize {
    let mut left: BTreeSet<usize> = at.iter().copied().collect();
    let mut most = 0;
    while let Some(first) = left.pop_first() {
        let (mut size, mut open) = (0, vec![first]);
        while let Some(pixel) = open.pop() {
            size += 1;
            let (x, y) = (pixel % width, pixel / width);
            for down in y.saturating_sub(1)..=y + 1 {
                for right in x.saturating_sub(1)..=(x + 1).min(width - 1) {
                    if left.remove(&(down * width + right)) {
                        open.push(down * width + right);
                    }
                }
            }
        }
        most = most.max(size);
    }
    most
}

/// How tall the letters are that `with` shows and `without` does not, in pixels: the tallest
/// height that a stretch at least two letters wide has. 0 when there are none.
fn letter_height(with: &RgbaFrame, without: &RgbaFrame) -> usize {
    let (width, height) = (with.width as usize, with.height as usize);
    let off: Vec<u8> = (with.pixels.as_chunks::<4>().0.iter())
        .zip(without.pixels.as_chunks::<4>().0)
        .map(|(p, q)| (0..3).map(|c| p[c].abs_diff(q[c])).max().unwrap_or(0))
        .collect();
    // Light the letters throw around them is weaker than the letters.
    let least = (off.iter().copied().max().unwrap_or(0) / 2).max(MOVED_LEVELS);
    let mut tallest = 0;
    // Spreading each pixel sideways closes the holes in and between letters, so a column runs from
    // the top of a line to its bottom; how far that takes depends on their size.
    for reach in [1, 2, 4, 8, 16, 32] {
        let mut tall = vec![0usize; height + 1];
        let mut run = vec![0usize; width];
        for y in 0..=height {
            let row = off.get(y * width..(y + 1) * width).unwrap_or(&[]);
            let mut near = vec![false; width];
            for (x, _) in row.iter().enumerate().filter(|(_, by)| **by >= least) {
                near[x.saturating_sub(reach)..(x + reach + 1).min(width)].fill(true);
            }
            for (run, on) in run.iter_mut().zip(near) {
                if on {
                    *run += 1;
                } else {
                    tall[*run] += 1;
                    *run = 0;
                }
            }
        }
        let mut columns = 0;
        let found = (1..=height).rev().find(|&letter| {
            columns += tall[letter];
            columns >= 2 * letter
        });
        // Farther than half a letter it would join more than a line.
        tallest = tallest.max(found.filter(|&letter| letter >= 2 * reach).unwrap_or(0));
    }
    tallest
}

/// The type size of the words that programs print from hidden texts, at moments over the scene.
fn letters_of(probe: &mut Probe<'_>) -> Vec<(f64, f64)> {
    let view = probe.view;
    let texts: BTreeSet<&String> = (view.program_prints.iter())
        .flat_map(|print| &print.texts)
        .collect();
    let texts: Vec<String> = texts.into_iter().cloned().collect();
    if texts.is_empty() {
        return Vec::new();
    }
    let end = view.duration;
    let opening = (0..).map(|turn| turn as f64 * 0.5);
    let opening = opening.take_while(|&time| time <= OPENING && time < end);
    let step = (end - OPENING) / LETTER_MOMENTS as f64;
    let rest = (0..LETTER_MOMENTS).map(|turn| OPENING + (turn as f64 + 0.5) * step);
    let rest = rest.filter(|_| step > 0.0);
    // On the output's own frames, as the picture plays.
    let frame = |time: f64| (time * view.fps).floor() / view.fps;
    let times: Vec<f64> = opening.chain(rest).map(frame).collect();
    let sizes = times.into_iter();
    sizes
        .map_while(|time| Some((time, probe.letters(time, &texts)?)))
        .collect()
}

/// How much of the whole picture a program fills with more than a flat color: the smaller of what
/// it changes, and what differs from its own most common color in the box around that.
fn filled(frame: &RgbaFrame, changed: &[usize]) -> f64 {
    let width = frame.width as usize;
    let color = |at: usize| [0, 1, 2].map(|c| frame.pixels[at * 4 + c]);
    let mut counts = std::collections::HashMap::new();
    let (mut left, mut right) = (width, 0);
    for &at in changed {
        *counts.entry(color(at).map(|c| c >> 4)).or_insert(0usize) += 1;
        (left, right) = (left.min(at % width), right.max(at % width));
    }
    // Ties go to the smaller color, so the answer never depends on the map's order.
    let Some((flat, _)) = counts
        .into_iter()
        .max_by_key(|&(key, count)| (count, std::cmp::Reverse(key)))
    else {
        return 0.0;
    };
    let (top, bottom) = (changed[0] / width, changed[changed.len() - 1] / width);
    let other = (top..=bottom)
        .flat_map(|y| (left..=right).map(move |x| y * width + x))
        .filter(|&at| {
            let color = color(at);
            (0..3).any(|c| (flat[c] * 16 + 8).abs_diff(color[c]) > 20)
        })
        .count();
    other.min(changed.len()) as f64 * 4.0 / frame.pixels.len().max(4) as f64
}

/// The output frames to draw between `spans`: all of them when they fit, else windows spread over
/// the whole and one frame each [`MOTION_STEP`] between.
fn ticks_of(on: &[usize], rate: f64) -> (BTreeSet<usize>, usize) {
    if on.len() <= MOST_FRAMES {
        return (on.iter().copied().collect(), on.len());
    }
    let step = ((MOTION_STEP * rate).round() as usize).max(1);
    let sparse: Vec<usize> = on.iter().copied().step_by(step).collect();
    // A very long span keeps half the frames for the windows, its steps further apart.
    let thin = sparse.len().div_ceil(MOST_FRAMES / 2).max(1);
    let mut ticks: BTreeSet<usize> = sparse.into_iter().step_by(thin).collect();
    let window = ((WINDOW_SECONDS * rate).ceil() as usize).max(2);
    let windows = ((MOST_FRAMES - ticks.len()) / window).max(1);
    let mut read = 0;
    for turn in 0..windows {
        let first = (on.len() - window) * turn / windows.saturating_sub(1).max(1);
        ticks.extend(&on[first..first + window]);
        read += window;
    }
    (ticks, read.min(on.len()))
}

/// The samples each program is on at.
fn spans_of(view: &CheckView, effects: &[&ViewEffect]) -> Vec<Vec<usize>> {
    // A hidden layer's program still counts while another program reads it, so a program with no
    // visible moment is tried whenever it is on.
    let shown = |effect: &ViewEffect, index: usize| {
        on_at(effect, view.times[index])
            && view
                .item_by_id(&effect.item_id)
                .is_some_and(|item| item.samples.opacity[index] > 0.02)
    };
    effects
        .iter()
        .map(|effect| {
            let all = 0..view.times.len();
            let seen: Vec<usize> = all.clone().filter(|&i| shown(effect, i)).collect();
            if seen.is_empty() {
                all.filter(|&i| on_at(effect, view.times[i])).collect()
            } else {
                seen
            }
        })
        .collect()
}

/// The output frames any program is on at.
fn frames_on(view: &CheckView, spans: &[Vec<usize>], rate: f64) -> Vec<usize> {
    let count = (view.duration * rate).round().max(1.0) as usize;
    let mut wanted = vec![false; view.times.len()];
    for &index in spans.iter().flatten() {
        wanted[index] = true;
    }
    (0..count)
        .filter(|&tick| wanted[view.frame_at(tick as f64 / rate)])
        .collect()
}

/// The cuts among `frames` and the frames between them it takes to tell, and whether those were
/// more than [`MOST_FILLED`]: then some cuts are missing.
fn cuts_among(probe: &mut Probe<'_>, frames: &[(usize, RgbaFrame)], rate: f64) -> (Vec<f64>, bool) {
    let mut all = frames.to_vec();
    loop {
        let room = MOST_FILLED.saturating_sub(all.len() - frames.len());
        let missing = missing(probe.view, &all, rate, room);
        let drawn = probe.draw_ticks(missing, rate);
        if drawn.is_empty() {
            break;
        }
        all.extend(drawn);
        all.sort_by_key(|frame| frame.0);
    }
    let ran_out = all.len() - frames.len() >= MOST_FILLED;
    (cuts_in(probe.view, &all, rate), ran_out)
}

/// What the picture of a scene with programs does over time, read from tiny frames of it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DrawnPace {
    /// Where it becomes another picture inside a layer, in seconds.
    pub cuts: Vec<f64>,
    /// The share of the picture that differs between two moments about [`MOTION_STEP`] apart:
    /// (from, to, share). No entry where no program draws the picture.
    pub changed: Vec<(f64, f64, f64)>,
}

impl DrawnPace {
    /// The most the picture changes between two moments that touch `from..to`, or `None` when no
    /// program draws there.
    pub fn most_changed(&self, from: f64, to: f64) -> Option<f64> {
        (self.changed.iter())
            .filter(|(start, end, _)| *start < to && *end > from)
            .map(|change| change.2)
            .reduce(f64::max)
    }

    /// Whether that much is seen as movement.
    pub fn moves(share: f64) -> bool {
        share >= MOVED_SHARE
    }
}

/// How much the picture changes from one frame to the next that is `step` frames or more later.
/// Two moments with a stretch between them that was not drawn are not compared.
fn changes_in(frames: &[(usize, RgbaFrame)], step: usize, rate: f64) -> Vec<(f64, f64, f64)> {
    let mut found = Vec::new();
    let mut last: Option<&(usize, RgbaFrame)> = None;
    for frame in frames {
        if let Some(before) = last {
            if frame.0 - before.0 < step.max(1) {
                continue;
            }
            if frame.0 - before.0 <= step * 2 {
                let share = crate::drawn_cuts::changed(&before.1, &frame.1);
                found.push((before.0 as f64 / rate, frame.0 as f64 / rate, share));
            }
        }
        last = Some(frame);
    }
    found
}

/// The times of the cuts a program draws ([`drawn_pace`]).
pub fn drawn_cuts(
    document: &Document,
    scene: &Scene,
    provider: &dyn FrameProvider,
    rate: f64,
    store: &ProbeStore,
    shelf: Option<&dyn PictureShelf>,
) -> Vec<f64> {
    drawn_pace(document, scene, provider, rate, store, shelf).cuts
}

/// The cuts and the movement a scene's programs draw: for an answer that counts shots or says
/// where the picture moves, and needs nothing else of the programs. Taken from what is kept,
/// else read from tiny frames, one each [`MOTION_STEP`] and all of them where the picture changes. A
/// long fast montage changes everywhere: it is read from the frames a check draws.
pub fn drawn_pace(
    document: &Document,
    scene: &Scene,
    provider: &dyn FrameProvider,
    rate: f64,
    store: &ProbeStore,
    shelf: Option<&dyn PictureShelf>,
) -> DrawnPace {
    if !has_program(document, scene) {
        return DrawnPace::default();
    }
    let key = key_of(document, &scene.id, rate, None);
    if let Some(pace) = kept_at(&store.paces, key) {
        return pace;
    }
    let options = CheckViewOptions {
        fps: None,
        reuse: true,
        fonts: None,
    };
    let Ok(view) = create_check_view(document, &scene.id, &options) else {
        return DrawnPace::default();
    };
    let effects: Vec<&ViewEffect> = effects_of(&view).collect();
    let kept = shelf.and_then(|shelf| KeptPictures::new(document, &view, shelf));
    let mut probe = Probe::new(&view, provider, &effects, kept);
    let drawn = drawn_at(&view);
    let mut on = frames_on(&view, &spans_of(&view, &effects), rate);
    on.retain(|&tick| drawn[view.frame_at(tick as f64 / rate)]);
    let step = ((MOTION_STEP * rate).round() as usize).max(1);
    let thin = on.len().div_ceil(step * MOST_FRAMES).max(1);
    let ticks = on
        .iter()
        .copied()
        .step_by(step * thin)
        .chain(on.last().copied());
    let frames = probe.draw_ticks(ticks.collect(), rate);
    let changed = changes_in(&frames, step * thin, rate);
    let (mut cuts, ran_out) = cuts_among(&mut probe, &frames, rate);
    if ran_out {
        let frames = probe.draw_ticks(ticks_of(&on, rate).0, rate);
        cuts = cuts_among(&mut probe, &frames, rate).0;
    }
    let pace = DrawnPace { cuts, changed };
    if probe.unchecked.is_none() && probe.broken.is_empty() {
        keep_at(&store.paces, key, pace.clone());
    }
    if let Some(kept) = probe.kept.take() {
        kept.save();
    }
    pace
}

/// Measures the programs of `view`. `rate` is the output's frame rate.
fn measure(
    view: &CheckView,
    provider: &dyn FrameProvider,
    rate: f64,
    kept: Option<KeptPictures<'_>>,
) -> ProgramReport {
    let effects: Vec<&ViewEffect> = effects_of(view).collect();
    let mut probe = Probe::new(view, provider, &effects, kept);
    let spans = spans_of(view, &effects);

    // 1. Tiny frames at the output rate.
    let on = frames_on(view, &spans, rate);
    let (ticks, read) = ticks_of(&on, rate);
    let frames = probe.draw_ticks(ticks, rate);
    let cuts = cuts_among(&mut probe, &frames, rate).0;

    // 2. Each program on and off.
    for (at, span) in spans.iter().enumerate() {
        compare(&mut probe, at, span, &frames, rate);
        if (effects[at].loops || effects[at].place) && probe.programs[at].error.is_none() {
            cut_short(&mut probe, at);
        }
    }

    for at in 0..probe.programs.len() {
        let effect = probe.programs[at].animation_id.clone();
        let mut cost = cost_of(view, &probe.times, &effect);
        if let Some(cost) = cost.as_mut().filter(|cost| cost.total() > SLOW_FRAME_MS) {
            confirm(&mut probe, at, cost);
        }
        probe.programs[at].cost = cost;
    }

    // 3. Motion, only where nothing else moves, so it is the program's. Every frame drawn since
    // the step began is asked, so something quick is not missed between two steps.
    let mut moving = Vec::new();
    let step = (MOTION_STEP * rate).round() as usize;
    let changed = changes_in(&frames, step, rate);
    let mut fills = Vec::new();
    let drawn = crate::drawn_cuts::drawn_at(view);
    let mut last: Option<(usize, &RgbaFrame)> = None;
    let mut seen = false;
    for (tick, frame) in &frames {
        let end = *tick as f64 / rate;
        if let Some((from, before)) = last {
            seen = seen || seen_to_move(before, frame);
            if tick - from < step.max(1) {
                continue;
            }
            if seen && !still_motion_at(view, view.frame_at(end)) {
                moving.push((from as f64 / rate, end));
            }
        }
        (last, seen) = (Some((*tick, frame)), false);
        if drawn[view.frame_at(end)] {
            let all: Vec<usize> = (0..frame.pixels.len() / 4).collect();
            fills.push((end, filled(frame, &all)));
        }
    }

    let flashes = flashes_of(&mut probe, &effects, &frames, rate);
    let letters = letters_of(&mut probe);
    if let Some(kept) = probe.kept.take() {
        kept.save();
    }
    ProgramReport {
        programs: probe.programs,
        moving,
        flashes,
        cuts,
        changed,
        fills,
        letters,
        unchecked: probe.unchecked,
        seconds: (on.len() as f64 / rate, read as f64 / rate),
    }
}

/// Fills in the moments of program `at`: three spread over its span, then the moments the picture
/// changed most and some more, until one shows a difference.
fn compare(
    probe: &mut Probe<'_>,
    at: usize,
    span: &[usize],
    frames: &[(usize, RgbaFrame)],
    rate: f64,
) {
    if span.is_empty() {
        return;
    }
    let view = probe.view;
    let id = probe.programs[at].animation_id.clone();
    let spread = |share: f64| view.times[span[((span.len() - 1) as f64 * share).round() as usize]];
    let mut pulses: Vec<(usize, f64)> = frames
        .windows(2)
        .filter(|pair| span.contains(&view.frame_at(pair[1].0 as f64 / rate)))
        .map(|pair| {
            let changed = apart(&pair[0].1, &pair[1].1, CHANGED_LEVELS).len();
            (changed, pair[1].0 as f64 / rate)
        })
        .filter(|pulse| pulse.0 > 0)
        .collect();
    pulses.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.total_cmp(&b.1)));
    let more = pulses
        .into_iter()
        .take(MORE_MOMENTS - 4)
        .map(|pulse| pulse.1)
        .chain([0.0, 0.1, 0.9, 1.0].map(spread));
    let times: Vec<f64> = [0.25, 0.5, 0.75]
        .map(spread)
        .into_iter()
        .chain(more)
        .collect();
    for (turn, time) in times.into_iter().enumerate() {
        if turn >= 3 && probe.programs[at].changes_picture() {
            break;
        }
        let Some(with) = probe.draw_whole(time) else {
            return;
        };
        if probe.programs[at].error.is_some() {
            return;
        }
        let Some(without) = probe.draw(time, COMPARE_WIDTH, std::slice::from_ref(&id)) else {
            return;
        };
        let changed = apart(&with, &without, CHANGED_LEVELS);
        let share = if changed.len() < CHANGED_PIXELS {
            0.0
        } else {
            changed.len() as f64 * 4.0 / with.pixels.len().max(4) as f64
        };
        let fill = filled(&with, &changed);
        probe.programs[at].moments.push((time, share, fill));
    }
}

/// Fills in where the loops of program `at` ran out of turns (magenta) and the rays of a drawn
/// place out of steps (yellow), at the first three compared moments.
fn cut_short(probe: &mut Probe<'_>, at: usize) {
    let id = probe.programs[at].animation_id.clone();
    let times: Vec<f64> = (probe.programs[at].moments.iter().take(3))
        .map(|moment| moment.0)
        .collect();
    for time in times {
        let (Some(plain), Some(shown)) = (
            probe.draw_whole(time),
            probe.draw_showing(time, COMPARE_WIDTH, &[], std::slice::from_ref(&id)),
        ) else {
            return;
        };
        let changed = apart(&plain, &shown, CHANGED_LEVELS);
        let pixels = shown.pixels.as_chunks::<4>().0;
        let yellow = |at: &&usize| pixels[**at][1] / 2 > pixels[**at][2];
        let short = changed.iter().filter(yellow).count();
        let share = |count: usize| {
            if count < CHANGED_PIXELS {
                0.0
            } else {
                count as f64 / pixels.len().max(1) as f64
            }
        };
        let facts = &mut probe.programs[at];
        facts.cut.push((time, share(changed.len() - short)));
        facts.short.push((time, share(short)));
    }
}

/// Every flashing stretch the programs make, each with the layer to fix. The program that makes the
/// worst of it is named and left out, and what still flashes is measured again, so that one answer
/// holds all of them.
fn flashes_of(
    probe: &mut Probe<'_>,
    effects: &[&ViewEffect],
    frames: &[(usize, RgbaFrame)],
    rate: f64,
) -> Vec<FlashSpan> {
    let second = rate.ceil() as usize;
    let around = |found: &[Flashes], tick: usize| {
        found
            .iter()
            .any(|f| tick + second >= f.from && tick <= f.to + second)
    };
    let mut frames: Vec<(usize, Cells)> = frames.iter().map(|(t, f)| (*t, Cells::of(f))).collect();
    let mut stretches = flashes_in(&frames, rate);
    // Only what still flashes in larger pictures counts.
    for width in [FLASH_FINE, PROOF_WIDTH] {
        if stretches.is_empty() {
            return Vec::new();
        }
        let ticks = frames.iter().map(|f| f.0).collect::<Vec<_>>();
        let drawn: Vec<(usize, Cells)> = ticks
            .into_iter()
            .filter(|&tick| around(&stretches, tick))
            .map_while(|tick| Some((tick, probe.light(tick as f64 / rate, width, &[])?)))
            .collect();
        stretches = flashes_in(&drawn, rate);
        if width == FLASH_FINE {
            frames = drawn;
        } else {
            frames.retain(|f| around(&stretches, f.0));
            stretches = flashes_in(&frames, rate);
        }
    }
    // What a viewer sees; the rest only finds who makes it.
    let finished = frames.clone();
    let view = probe.view;
    let id = |effect: &ViewEffect| effect.animation_id.clone().unwrap_or_default();
    let on = |effect: &ViewEffect, tick: usize| {
        let time = tick as f64 / rate;
        on_at(effect, time)
            && view
                .item_by_id(&effect.item_id)
                .is_some_and(|item| item.samples.opacity[view.frame_at(time)] > 0.02)
    };
    let mut out: Vec<String> = Vec::new();
    let mut spans = Vec::new();
    // Each turn leaves out one more program, or the frames around a peak that is not theirs.
    for _ in 0..effects.len() * 2 {
        let Some(worst) = stretches.iter().max_by(|a, b| a.share.total_cmp(&b.share)) else {
            break;
        };
        // A second on either side of the peak holds every flash that counts there.
        let near = worst.peak.saturating_sub(second)..=worst.peak + second;
        let ticks: Vec<usize> = frames
            .iter()
            .map(|f| f.0)
            .filter(|t| near.contains(t))
            .collect();
        let half = worst.share / 2.0;
        let whole: Vec<(usize, Cells)> = (frames.iter())
            .filter(|f| near.contains(&f.0))
            .cloned()
            .collect();
        let most_swing = swing(&whole, worst.place) * (1.0 - OWN_SWING);
        // How much still flashes, and whether a real part of the brightness holds still. An area
        // just over the limit falls under it with anything left out, so the first is not enough.
        let mut without = |more: &[&ViewEffect]| {
            let skip: Vec<String> = out
                .iter()
                .cloned()
                .chain(more.iter().map(|e| id(e)))
                .collect();
            let mut drawn = Vec::with_capacity(ticks.len());
            for &tick in &ticks {
                drawn.push((tick, probe.light(tick as f64 / rate, FLASH_FINE, &skip)?));
            }
            let left = (flashes_in(&drawn, rate).iter())
                .map(|f| f.share)
                .fold(0.0, f64::max);
            let swings = swing(&drawn, worst.place);
            Some((left <= half && swings <= most_swing, swings))
        };
        let mut here: Vec<&ViewEffect> = effects
            .iter()
            .copied()
            .filter(|e| !out.contains(&id(e)) && ticks.iter().any(|&tick| on(e, tick)))
            .collect();
        // Those on at the peak first: one of them is nearly always it.
        here.sort_by_key(|e| !on(e, worst.peak));
        let mut cause: Option<(&ViewEffect, bool, f64)> = None;
        for &effect in &here {
            let Some((ends, left)) = without(&[effect]) else {
                continue;
            };
            if ends || cause.is_none_or(|(_, _, least)| left < least) {
                cause = Some((effect, ends, left));
            }
            if ends {
                break;
            }
        }
        // Footage or cuts that flash by themselves are not a program's doing; two programs that
        // flash in the same place are.
        let mut all = Vec::new();
        let mut made = (cause.filter(|(_, ends, _)| *ends)).map(|(effect, ..)| effect);
        if made.is_none()
            && here.len() > 1
            && let Some((true, still)) = without(&here)
        {
            // The one that swings the light most with every other left out, when that is much.
            let mut most = swing(&whole, worst.place) * OWN_SWING;
            for (at, &effect) in here.iter().enumerate() {
                let others = [&here[..at], &here[at + 1..]].concat();
                let own = without(&others).map_or(0.0, |(_, swings)| swings - still);
                if own >= most {
                    (made, most) = (Some(effect), own);
                }
            }
            if made.is_none() {
                all.clone_from(&here);
            }
        }
        if !all.is_empty() {
            // None of them alone: the shots they draw flash as they follow each other.
            all.retain(|e| (worst.from..=worst.to).any(|tick| on(e, tick)));
            all.sort_by_key(|e| (worst.from..=worst.to).find(|&tick| on(e, tick)));
            let mut item_ids: Vec<String> = all.iter().map(|e| e.item_id.clone()).collect();
            item_ids.dedup();
            let time = |tick: usize| tick.saturating_sub(1) as f64 / rate;
            spans.push(FlashSpan {
                item_ids,
                cuts: false,
                from: time(worst.from),
                to: worst.to as f64 / rate,
                second: time(worst.second),
                worst: worst.worst,
                share: worst.share,
                place: worst.place,
            });
        }
        let Some(cause) = made else {
            frames.retain(|(tick, _)| !near.contains(tick));
            stretches = flashes_in(&frames, rate);
            continue;
        };
        // With another program left out, this one may flash where the finished picture hides it.
        let seen = out.is_empty()
            || [worst.from, worst.peak, worst.to].into_iter().any(|tick| {
                let time = tick as f64 / rate;
                let without = probe.draw(time, FLASH_FINE, &[id(cause)]);
                (probe.draw(time, FLASH_FINE, &[]).zip(without))
                    .is_some_and(|(a, b)| apart(&a, &b, CHANGED_LEVELS).len() >= CHANGED_PIXELS)
            });
        out.push(id(cause));
        for (tick, frame) in frames.iter_mut().filter(|f| on(cause, f.0)) {
            if let Some(drawn) = probe.light(*tick as f64 / rate, FLASH_FINE, &out) {
                *frame = drawn;
            }
        }
        let left = flashes_in(&frames, rate);
        for was in stretches.iter().filter(|_| seen) {
            // The part of the stretch it is on for: other programs may carry on with it.
            let own: Vec<usize> = frames
                .iter()
                .map(|f| f.0)
                .filter(|&tick| (was.from..=was.to).contains(&tick) && on(cause, tick))
                .collect();
            let (Some(&from), Some(&to)) = (own.first(), own.last()) else {
                continue;
            };
            let there: Vec<(usize, Cells)> = (finished.iter())
                .filter(|f| (from.saturating_sub(1)..=to).contains(&f.0))
                .cloned()
                .collect();
            let shown = flashes_in(&there, rate);
            let shown = (shown.iter().max_by_key(|f| f.worst)).unwrap_or(was);
            let still = left
                .iter()
                .filter(|now| now.from <= to && now.to >= from)
                .map(|now| now.share)
                .fold(0.0, f64::max);
            if was.peak == worst.peak || still <= was.share / 2.0 {
                spans.push(FlashSpan {
                    item_ids: vec![cause.item_id.clone()],
                    cuts: false,
                    from: from.saturating_sub(1) as f64 / rate,
                    to: to as f64 / rate,
                    second: shown.second.saturating_sub(1) as f64 / rate,
                    worst: shown.worst,
                    share: shown.share,
                    place: shown.place,
                });
            }
        }
        stretches = left;
    }
    spans.sort_by(|a, b| a.from.total_cmp(&b.from));
    spans
}

/// Names a report by all that decides it: the scene (its programs' code is in it), the other
/// scenes when components may draw them, the document's other fields, and both frame rates.
fn key_of(document: &Document, scene_id: &str, rate: f64, fps: Option<f64>) -> u64 {
    let mut hash = DefaultHasher::new();
    for scene in &document.scenes {
        if scene.id == scene_id || !document.extra.is_empty() {
            serde_json::to_string(scene)
                .unwrap_or_default()
                .hash(&mut hash);
        }
    }
    serde_json::to_string(&(&document.extra, &document.data_lists))
        .unwrap_or_default()
        .hash(&mut hash);
    (scene_id, rate.to_bits(), fps.map(f64::to_bits)).hash(&mut hash);
    hash.finish()
}

/// Measures the scene's programs, or takes the answers kept for the same scene, and puts them on
/// the view. Nothing happens in a scene without a program.
pub fn probe_programs(
    document: &Document,
    view: &mut CheckView,
    provider: &dyn FrameProvider,
    rate: f64,
    ctx: &CheckContext<'_>,
) {
    if effects_of(view).next().is_none() || view.times.is_empty() {
        return;
    }
    // Drawn from here on: motion no longer assumes that an undrawn program moves.
    view.programs = Some(Arc::default());
    let store = ctx.program_store;
    let key = key_of(document, &view.scene_id, rate, Some(view.fps));
    let kept = store.and_then(|store| kept_at(&store.kept, key));
    let report = kept.unwrap_or_else(|| {
        let kept = (ctx.picture_shelf).and_then(|shelf| KeptPictures::new(document, view, shelf));
        let report = Arc::new(measure(view, provider, rate, kept));
        // A failure may come from something outside the scene (a depth map not made yet), so it is
        // asked again.
        let failed =
            report.unchecked.is_some() || report.programs.iter().any(|p| p.error.is_some());
        if let Some(store) = store
            && !failed
        {
            keep_at(&store.kept, key, Arc::clone(&report));
            let key = key_of(document, &view.scene_id, rate, None);
            // Review named its moments by the cuts it read: they stay.
            if kept_at(&store.paces, key).is_none() {
                let (cuts, changed) = (report.cuts.clone(), report.changed.clone());
                keep_at(&store.paces, key, DrawnPace { cuts, changed });
            }
        }
        report
    });
    view.programs = Some(report);
    let count = view.times.len();
    let moving: Vec<Vec<usize>> = view
        .items
        .iter()
        .map(|item| (0..count).filter(|&i| moves_at(view, item, i)).collect())
        .collect();
    for (item, indexes) in view.items.iter_mut().zip(moving) {
        for index in indexes {
            item.samples.moving.get_or_insert_with(|| vec![0u8; count])[index] = 1;
        }
    }
}
