//! The small pictures a check draws of a scene with programs, kept for the next check. Each is
//! named by all that decides it: what plays at its moment, as far back as a program there
//! remembers. So after an edit only the moments it touches are drawn again.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};

use kino_anim::{PROGRAM_EFFECT, animation_tree_entries};
use kino_schema::{Animation, Document, Layer, LayerType, Scene};
use serde_json::Value;

use crate::check_view::CheckView;
use crate::flashing::Cells;
use crate::pixels::RgbaFrame;
use crate::programs::ProgramTime;

/// Bytes of pictures kept for one scene, the least recently used out first.
const MOST_BYTES: usize = 64 << 20;
/// Seconds around a moment that still count as it: a shutter, the view's own sampling.
const MARGIN: f64 = 0.1;
/// Starts the kept bytes; another number says they are written another way.
const FORMAT: u64 = 2;

/// Where the pictures of a scene stay between checks.
pub trait PictureShelf: Sync {
    fn load(&self, scene_id: &str) -> Option<Vec<u8>>;
    fn keep(&self, scene_id: &str, pictures: &[u8]);
    /// Changes when the file behind a layer's `src` does.
    fn stamp(&self, src: &str) -> u64;
}

/// One kept answer: a picture and what its programs cost, or only the light and color of its cells.
#[derive(Clone)]
pub(crate) enum Kept {
    Picture(RgbaFrame, Vec<ProgramTime>),
    Light(Cells),
}

impl Kept {
    fn bytes(&self) -> usize {
        match self {
            Kept::Picture(frame, times) => frame.pixels.len() + times.len() * 64 + 32,
            Kept::Light(cells) => cells.light.len() * 12 + 32,
        }
    }
}

/// A program on a layer: when it is on, how far around a moment it looks, and what it reads
/// besides layers.
struct Program {
    id: String,
    on: (f64, f64),
    /// It remembers everything since it began.
    remembers: bool,
    /// It draws two shots, one of them from beyond its own time.
    shots: bool,
    /// Seconds it looks back and ahead.
    reach: f64,
    hears: bool,
}

struct Part {
    id: String,
    hash: u64,
    /// The layers named anywhere in it, and those inside it.
    names: Vec<usize>,
    inside: Vec<usize>,
    /// How many of the view's samples up to each one show it; `None` when the view does not say.
    shown: Option<Vec<u32>>,
    /// It draws nothing by itself: a sound, or a hidden layer only a program can read.
    unseen: bool,
    sound: bool,
    programs: Vec<Program>,
}

/// The pictures of one scene, and the names of its moments.
pub(crate) struct KeptPictures<'a> {
    view: &'a CheckView,
    shelf: &'a dyn PictureShelf,
    /// What every picture depends on, and what only those with a program that hears the music do.
    ground: u64,
    music: u64,
    parts: Vec<Part>,
    /// A program under everything: any layer may be in any picture.
    all: bool,
    pictures: HashMap<u64, (usize, Kept)>,
    turn: usize,
    changed: bool,
}

fn hash_of(value: impl Hash) -> u64 {
    let mut hash = DefaultHasher::new();
    value.hash(&mut hash);
    hash.finish()
}

fn text_of(value: impl serde::Serialize) -> String {
    serde_json::to_string(&value).unwrap_or_default()
}

/// The indexes in `ids` of every text anywhere in `value` that is one.
fn names_in(value: &Value, ids: &HashMap<&str, usize>, out: &mut BTreeSet<usize>) {
    match value {
        Value::String(text) => out.extend(ids.get(text.as_str())),
        Value::Array(list) => list.iter().for_each(|one| names_in(one, ids, out)),
        Value::Object(map) => map.values().for_each(|one| names_in(one, ids, out)),
        _ => {}
    }
}

fn runs_program(list: &[Animation]) -> bool {
    animation_tree_entries(list, true, false).is_ok_and(|entries| {
        entries.iter().any(
            |entry| matches!(&entry.animation, Animation::Effect(e) if e.effect == PROGRAM_EFFECT),
        )
    })
}

/// The programs of `layer`, and the hash of the lists of numbers they read.
fn programs_of(document: &Document, view: &CheckView, layer: &Layer) -> (Vec<Program>, u64) {
    let mut lists = BTreeMap::new();
    let mut found = Vec::new();
    for entry in animation_tree_entries(&layer.animations, true, false).unwrap_or_default() {
        let Animation::Effect(effect) = &entry.animation else {
            continue;
        };
        if effect.effect != PROGRAM_EFFECT {
            continue;
        }
        for name in effect.data.values() {
            let list = document.data_lists.as_ref().and_then(|all| all.get(name));
            lists.insert(name.clone(), list.map(text_of));
        }
        let code = effect.code.as_deref().unwrap_or_default();
        let header = kino_program::check(code).ok();
        let on = (view.effects.iter())
            .find(|one| one.animation_id.as_ref() == Some(&effect.id))
            .map_or((f64::MIN, f64::MAX), |one| {
                (
                    if one.hold_before { f64::MIN } else { one.start },
                    if one.hold_after { f64::MAX } else { one.end },
                )
            });
        let states = ["step", "step2", "force", "fly"];
        // Every word that reads another moment ends in one of these.
        let looks = code.contains("before") || code.contains("after");
        found.push(Program {
            id: effect.id.clone(),
            on,
            remembers: header.is_none()
                || states
                    .iter()
                    .any(|name| code.contains(&format!("fn {name}"))),
            shots: header.as_ref().is_none_or(|h| h.shots),
            reach: (header.as_ref().filter(|_| looks))
                .map_or(0.0, |h| f64::from(h.history) * f64::from(h.every)),
            hears: header.as_ref().is_none_or(|h| h.hears()),
        });
    }
    (found, hash_of(lists))
}

impl<'a> KeptPictures<'a> {
    pub(crate) fn new(
        document: &Document,
        view: &'a CheckView,
        shelf: &'a dyn PictureShelf,
    ) -> Option<Self> {
        let scene = document
            .scenes
            .iter()
            .find(|scene| scene.id == view.scene_id)?;
        let others: Vec<&Scene> = (document.scenes.iter())
            .filter(|one| one.id != scene.id)
            .collect();
        let ids: HashMap<&str, usize> = (scene.layers.iter().enumerate())
            .map(|(at, layer)| (layer.id.as_str(), at))
            .collect();
        let parts = scene.layers.iter().map(|layer| {
            let mut names = BTreeSet::new();
            names_in(
                &serde_json::to_value(layer).unwrap_or_default(),
                &ids,
                &mut names,
            );
            let (programs, lists) = programs_of(document, view, layer);
            // A component draws other scenes.
            let others = (layer.layer_type == LayerType::Component).then(|| text_of(&others));
            let stamp = (!layer.src.is_empty()).then(|| shelf.stamp(&layer.src));
            let drawn = (view.item_by_id(&layer.id)).filter(|item| !item.is_mask);
            Part {
                id: layer.id.clone(),
                hash: hash_of((text_of(layer), lists, others, stamp)),
                names: names.into_iter().collect(),
                inside: (scene.layers.iter().enumerate())
                    .filter(|(_, one)| one.parent_id.as_ref() == Some(&layer.id))
                    .map(|(at, _)| at)
                    .collect(),
                shown: drawn.map(|item| {
                    let mut sum = 0;
                    (item.samples.opacity.iter())
                        .map(|&opacity| {
                            sum += u32::from(opacity > 0.0);
                            sum
                        })
                        .collect()
                }),
                unseen: !layer.visible || layer.layer_type == LayerType::Audio,
                sound: layer.layer_type == LayerType::Audio,
                programs,
            }
        });
        let parts: Vec<Part> = parts.collect();
        // What the ground holds: the scene without its layers and the plans that draw nothing.
        let mut ground = Scene {
            layers: Vec::new(),
            ..scene.clone()
        };
        ground.name.clear();
        (ground.assertions, ground.rests, ground.moves) = (None, None, None);
        ground.footage = None;
        let under = runs_program(&scene.background_animations);
        let inner = (parts.iter().zip(&scene.layers))
            .any(|(_, layer)| layer.layer_type == LayerType::Component)
            && (others.iter().flat_map(|one| &one.layers))
                .any(|layer| runs_program(&layer.animations));
        let mut kept = Self {
            view,
            shelf,
            ground: hash_of((
                FORMAT,
                text_of(&ground),
                text_of(&document.extra),
                document.shutter_angle.map(f64::to_bits),
            )),
            music: hash_of(text_of((
                &document.rhythm,
                &document.cues,
                document.board.as_ref().map(|board| &board.music),
            ))),
            parts,
            all: under || inner,
            pictures: HashMap::new(),
            turn: 0,
            changed: false,
        };
        if let Some(bytes) = shelf.load(&view.scene_id) {
            kept.read(&bytes);
        }
        Some(kept)
    }

    fn shows(&self, part: &Part, from: f64, to: f64) -> bool {
        let Some(shown) = &part.shown else {
            return !part.unseen;
        };
        let last = shown.len().saturating_sub(1);
        let first = self.view.frame_at(from).saturating_sub(1);
        let end = (self.view.frame_at(to) + 1).min(last);
        let before = if first == 0 { 0 } else { shown[first - 1] };
        shown.get(end).is_some_and(|sum| *sum > before)
    }

    /// The layers that decide the picture at `time`, in their order.
    fn deciding(&self, time: f64) -> BTreeSet<usize> {
        if self.all {
            return (0..self.parts.len()).collect();
        }
        let (mut from, mut to) = (time - MARGIN, time + MARGIN);
        let mut found = BTreeSet::new();
        loop {
            let before = (found.len(), from, to);
            for (at, part) in self.parts.iter().enumerate() {
                if self.shows(part, from, to) {
                    found.insert(at);
                }
            }
            // What they name, however hidden, and what is inside that.
            let mut open: Vec<usize> = found.iter().copied().collect();
            let mut read = BTreeSet::new();
            while let Some(at) = open.pop() {
                let part = &self.parts[at];
                let inside = read.contains(&at).then_some(&part.inside);
                for &next in part.names.iter().chain(inside.into_iter().flatten()) {
                    let fresh = found.insert(next);
                    if (next != at && read.insert(next)) || fresh {
                        open.push(next);
                    }
                }
            }
            let mut hears = false;
            for program in found.iter().flat_map(|&at| &self.parts[at].programs) {
                let (start, end) = program.on;
                if time + MARGIN < start || time - MARGIN > end {
                    continue;
                }
                hears |= program.hears;
                if program.remembers || program.shots {
                    from = from.min(start - MARGIN);
                }
                if program.shots {
                    to = to.max(end + MARGIN);
                }
                from = from.min(time - program.reach - MARGIN);
                to = to.max(time + program.reach + MARGIN);
            }
            if hears {
                let sounds = self.parts.iter().enumerate().filter(|(_, part)| part.sound);
                found.extend(sounds.map(|(at, _)| at));
            }
            if before == (found.len(), from, to) {
                return found;
            }
        }
    }

    /// The name of the picture at `time` without the programs of `skip`, with the pixels of `cut`
    /// marked.
    pub(crate) fn name(&self, time: f64, size: (u32, u32), skip: &[String], cut: &[String]) -> u64 {
        let mut hash = DefaultHasher::new();
        (self.ground, time.to_bits(), size).hash(&mut hash);
        let mut hears = false;
        for at in self.deciding(time) {
            let part = &self.parts[at];
            (&part.id, part.hash).hash(&mut hash);
            for program in &part.programs {
                (skip.contains(&program.id), cut.contains(&program.id)).hash(&mut hash);
                hears |= program.hears;
            }
        }
        if self.all {
            (skip, cut).hash(&mut hash);
        }
        (hears || self.all).then_some(self.music).hash(&mut hash);
        hash.finish()
    }

    pub(crate) fn get(&mut self, name: u64) -> Option<Kept> {
        self.turn += 1;
        let (turn, kept) = self.pictures.get_mut(&name)?;
        *turn = self.turn;
        Some(kept.clone())
    }

    pub(crate) fn put(&mut self, name: u64, kept: Kept) {
        self.turn += 1;
        self.changed = true;
        self.pictures.insert(name, (self.turn, kept));
    }

    /// Hands the shelf the pictures used last, when any is new.
    pub(crate) fn save(self) {
        if !self.changed {
            return;
        }
        let mut all: Vec<(u64, usize, Kept)> = (self.pictures.into_iter())
            .map(|(name, (turn, kept))| (name, turn, kept))
            .collect();
        all.sort_by_key(|one| std::cmp::Reverse(one.1));
        let mut room = MOST_BYTES;
        all.retain(|one| {
            let left = room.checked_sub(one.2.bytes());
            room = left.unwrap_or(0);
            left.is_some()
        });
        let mut out = Vec::with_capacity(MOST_BYTES - room + 64);
        out.extend(FORMAT.to_le_bytes());
        // The oldest first, so that reading gives them their turns back.
        for (name, _, kept) in all.iter().rev() {
            out.extend(name.to_le_bytes());
            let mut number = |n: usize| out.extend((n as u32).to_le_bytes());
            match kept {
                Kept::Picture(frame, times) => {
                    [0, frame.width as usize, frame.height as usize, times.len()]
                        .into_iter()
                        .for_each(&mut number);
                    out.extend(&frame.pixels);
                    for time in times {
                        out.extend((time.effect.len() as u32).to_le_bytes());
                        out.extend(time.effect.as_bytes());
                        out.extend(time.step_ms.to_le_bytes());
                        out.extend(time.draw_ms.to_le_bytes());
                    }
                }
                Kept::Light(cells) => {
                    [1, cells.cols, cells.rows, 0]
                        .into_iter()
                        .for_each(&mut number);
                    let tint = cells.tint.as_flattened();
                    out.extend((cells.light.iter().chain(tint)).flat_map(|one| one.to_le_bytes()));
                }
            }
        }
        self.shelf.keep(&self.view.scene_id, &out);
    }

    /// Takes back what `save` wrote, up to the first thing that does not read.
    fn read(&mut self, bytes: &[u8]) {
        let mut left = bytes;
        if take(&mut left).map(u64::from_le_bytes) != Some(FORMAT) {
            return;
        }
        while let Some((name, kept)) = read_one(&mut left) {
            self.turn += 1;
            self.pictures.insert(name, (self.turn, kept));
        }
    }
}

fn take<const N: usize>(left: &mut &[u8]) -> Option<[u8; N]> {
    let (head, rest) = left.split_first_chunk::<N>()?;
    *left = rest;
    Some(*head)
}

fn read_one(left: &mut &[u8]) -> Option<(u64, Kept)> {
    let name = u64::from_le_bytes(take(left)?);
    let mut number = || Some(u32::from_le_bytes(take(left)?));
    let (kind, width, height, count) = (number()?, number()?, number()?, number()?);
    let cells = (width as usize).checked_mul(height as usize)?;
    // Four bytes a pixel, or three numbers a cell: its light, then its red and blue.
    let each = if kind == 1 { 12 } else { 4 };
    let (head, rest) = left.split_at_checked(cells.checked_mul(each)?)?;
    *left = rest;
    if kind == 1 {
        let numbers = head.as_chunks::<4>().0.iter();
        let mut light: Vec<f32> = numbers.map(|four| f32::from_le_bytes(*four)).collect();
        let tint = light.split_off(cells).as_chunks::<2>().0.to_vec();
        return Some((
            name,
            Kept::Light(Cells {
                cols: width as usize,
                rows: height as usize,
                light,
                tint,
            }),
        ));
    }
    let mut times = Vec::new();
    for _ in 0..count {
        let long = u32::from_le_bytes(take(left)?) as usize;
        let (effect, rest) = left.split_at_checked(long)?;
        *left = rest;
        times.push(ProgramTime {
            effect: String::from_utf8(effect.to_vec()).ok()?,
            step_ms: f64::from_le_bytes(take(left)?),
            draw_ms: f64::from_le_bytes(take(left)?),
        });
    }
    let frame = RgbaFrame {
        width,
        height,
        pixels: head.to_vec(),
        cover: None,
        script_issues: Vec::new(),
    };
    Some((name, Kept::Picture(frame, times)))
}
