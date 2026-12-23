//! Small real pictures of each shot, for the film lane and the saving screen.
//!
//! Drawing code calls [`get`] and [`film_strip`] on the window's thread; both only look up what
//! is held and never wait. The pictures come from two places:
//! - free: the stage draws a frame anyway, and that frame lands in a part of a shot that has no
//!   picture yet (`stage_frames`),
//! - one background job at low priority (`kino_agent::look::ShotPicturePainter`), nearest the
//!   playhead first, newest version only, and only while `ShotPictures::plan` is told to go.
//!
//! Held in memory: at most [`MEMORY_LIMIT`] pictures of the open video (about 58 KB each at
//! 16:9), plus one strip. On disk: `cache/shots`, 16 MiB, named by what the picture shows.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use gpui::RenderImage;
use kino_agent::look::{SHOT_PICTURE_EDGE, ShotPictureAnswer, ShotPictureAsk};
use kino_render_gpu::ffmpeg_pipe::RgbaFrameBuffer;
use kino_schema::Document;

use crate::shell::rgba_to_render_image;

/// Fewest places for a picture on a shot's card, while the video has room for them.
const SLOTS: usize = 4;
/// Most shot pictures held at once. A video with many shots gets fewer for each shot.
const MEMORY_LIMIT: usize = 384;
/// Length of film one picture stands for in a long shot, while the video has room for them.
const PICTURE_SECS: f64 = 1.0;
/// Most pictures in a strip of the whole film.
const STRIP_LIMIT: usize = 48;
/// No shot has this id: it names the pictures made only for the strip.
const STRIP: &str = "";

thread_local! {
    /// The pictures of the video open in the window.
    static PICTURES: RefCell<ShotPictures> = RefCell::default();
}

/// How many places for pictures a shot has, start to end.
pub fn places(shot_id: &str) -> usize {
    PICTURES.with_borrow(|pictures| pictures.held.get(shot_id).map_or(SLOTS, |s| s.held.len()))
}

/// The place that stands for the moment `share` (0 to 1) into a shot.
pub fn place_at(shot_id: &str, share: f32) -> usize {
    PICTURES.with_borrow(|pictures| match pictures.held.get(shot_id) {
        Some(shot) => shot.place_at(share),
        None => (share.clamp(0.0, 0.999) * SLOTS as f32) as usize,
    })
}

/// The picture for place `slot` of a shot, or `None` while there is none:
/// draw the card without it and fade it in when it comes (the window redraws then).
pub fn get(shot_id: &str, slot: usize) -> Option<Arc<RenderImage>> {
    PICTURES
        .with_borrow(|pictures| pictures.get(shot_id, slot))
        .or_else(|| crate::fixtures::fixture_shot_picture(shot_id))
}

/// `n` pictures evenly spaced through the whole film, in order (at most 48). A place whose shot
/// has no picture yet is `None`. While this is called, the job also makes the pictures the strip
/// needs that no shot card has.
pub fn film_strip(n: usize) -> Vec<Option<Arc<RenderImage>>> {
    let mut strip = PICTURES.with_borrow_mut(|pictures| pictures.film_strip(n));
    let count = strip.len().max(1) as f64;
    for (index, place) in strip.iter_mut().enumerate().filter(|(_, p)| p.is_none()) {
        *place = crate::fixtures::fixture_film_picture((index as f64 + 0.5) / count);
    }
    strip
}

/// Runs `with` on the open video's pictures (the window's own hooks).
pub(crate) fn with_pictures<T>(with: impl FnOnce(&mut ShotPictures) -> T) -> T {
    PICTURES.with_borrow_mut(with)
}

/// One picture the open video should have.
#[derive(Clone, Debug)]
struct Moment {
    shot_id: String,
    slot: usize,
    scene_index: usize,
    /// Seconds from the start of the scene, on a frame.
    time_secs: f64,
    /// Seconds from the start of the film.
    film_secs: f64,
    /// The part of the film this picture stands for.
    part: (f64, f64),
}

struct Held {
    image: Arc<RenderImage>,
    /// The picture's name in the cache; `None` for a stand-in taken near the moment.
    key: Option<String>,
}

/// The places of one shot and what they hold.
#[derive(Default)]
struct HeldShot {
    /// Where each place ends, as a share of the shot.
    ends: Vec<f32>,
    held: Vec<Option<Held>>,
}

impl HeldShot {
    fn place_at(&self, share: f32) -> usize {
        let after = self.ends.partition_point(|end| *end <= share);
        after.min(self.ends.len().saturating_sub(1))
    }

    /// Moves the pictures of an older version here, each to the place that has its moment now.
    /// Those with no place go.
    fn take_from(&mut self, old: HeldShot) {
        let mut start = 0.0;
        for (end, held) in old.ends.into_iter().zip(old.held) {
            let place = self.place_at((start + end) / 2.0);
            start = end;
            if let Some(free @ None) = self.held.get_mut(place) {
                *free = held;
            }
        }
    }
}

/// What the background job and the stage thread share with the window.
#[derive(Default)]
struct Desk {
    document: Option<Arc<Document>>,
    /// Pictures not made or not looked at since the video changed, with the key now held.
    pending: Vec<(Moment, Option<String>)>,
    playhead_secs: f64,
    /// Whether pictures may be made now.
    go: bool,
    job_running: bool,
    /// Pictures made and not collected by the window yet.
    made: Vec<Made>,
}

struct Made {
    document: Arc<Document>,
    shot_id: String,
    slot: usize,
    image: Arc<RenderImage>,
    key: Option<String>,
}

/// Handle to the shared desk, for the threads that make pictures.
#[derive(Clone, Default)]
pub struct PictureDesk(Arc<Mutex<Desk>>);

impl PictureDesk {
    fn lock(&self) -> MutexGuard<'_, Desk> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The picture to make now: the one nearest the playhead. `None` ends the job: nothing is
    /// left, the video changed, or pictures may not be made now.
    pub(crate) fn next(&self, document: &Arc<Document>) -> Option<ShotPictureAsk> {
        let mut desk = self.lock();
        if !desk.go || !is_same(desk.document.as_ref(), document) {
            return None;
        }
        let nearest = nearest(&desk.pending, desk.playhead_secs)?;
        let (moment, held_key) = desk.pending.swap_remove(nearest);
        Some(ShotPictureAsk {
            shot_id: moment.shot_id,
            slot: moment.slot,
            scene_index: moment.scene_index,
            time_secs: moment.time_secs,
            held_key,
        })
    }

    /// Hands in the job's answer. Call it off the window's thread: it builds the image.
    pub(crate) fn answer(
        &self,
        document: &Arc<Document>,
        ask: ShotPictureAsk,
        answer: ShotPictureAnswer,
    ) {
        if let ShotPictureAnswer::Picture { key, frame } = answer {
            self.put(document, ask, &frame, Some(key));
        }
    }

    /// Hands in a picture. `key` is `None` for a stand-in taken near the asked moment.
    pub(crate) fn put(
        &self,
        document: &Arc<Document>,
        ask: ShotPictureAsk,
        frame: &RgbaFrameBuffer,
        key: Option<String>,
    ) {
        let Some(image) = rgba_to_render_image(frame.width, frame.height, &frame.data) else {
            return;
        };
        let mut desk = self.lock();
        if key.is_some() && is_same(desk.document.as_ref(), document) {
            desk.pending
                .retain(|(moment, _)| (&moment.shot_id, moment.slot) != (&ask.shot_id, ask.slot));
        }
        desk.made.push(Made {
            document: Arc::clone(document),
            shot_id: ask.shot_id,
            slot: ask.slot,
            image,
            key,
        });
    }

    pub(crate) fn job_ended(&self) {
        self.lock().job_running = false;
    }
}

fn is_same(shown: Option<&Arc<Document>>, document: &Arc<Document>) -> bool {
    shown.is_some_and(|shown| Arc::ptr_eq(shown, document))
}

/// The pending picture closest to the playhead; of two as close, the earlier one.
fn nearest(pending: &[(Moment, Option<String>)], playhead_secs: f64) -> Option<usize> {
    let far = |moment: &Moment| {
        let (start, end) = moment.part;
        (start - playhead_secs).max(playhead_secs - end).max(0.0)
    };
    pending
        .iter()
        .enumerate()
        .min_by(|(_, (a, _)), (_, (b, _))| {
            far(a)
                .total_cmp(&far(b))
                .then(a.film_secs.total_cmp(&b.film_secs))
        })
        .map(|(index, _)| index)
}

/// A frame the stage is about to draw that a shot card can use too.
#[derive(Clone)]
pub struct FreePicture {
    pub(crate) ask: ShotPictureAsk,
    /// The frame is the card's own moment, so it is kept like one the job made.
    pub(crate) exact: bool,
    pub(crate) desk: PictureDesk,
}

/// The pictures held for the open video. Lives on the window's thread.
#[derive(Default)]
pub struct ShotPictures {
    desk: PictureDesk,
    document: Option<Arc<Document>>,
    moments: Vec<Moment>,
    total_secs: f64,
    held: HashMap<String, HeldShot>,
    strip: Vec<Option<Held>>,
    /// The strip was drawn since the last `plan`.
    strip_asked: bool,
}

impl ShotPictures {
    pub fn get(&self, shot_id: &str, slot: usize) -> Option<Arc<RenderImage>> {
        (self.held.get(shot_id)?.held.get(slot)?.as_ref()).map(|held| Arc::clone(&held.image))
    }

    fn held_at(&self, moment: &Moment) -> Option<&Held> {
        self.held
            .get(&moment.shot_id)?
            .held
            .get(moment.slot)?
            .as_ref()
    }

    pub fn film_strip(&mut self, n: usize) -> Vec<Option<Arc<RenderImage>>> {
        let n = n.min(STRIP_LIMIT);
        self.strip_asked = true;
        if self.strip.len() != n {
            self.strip.clear();
            self.strip.resize_with(n, || None);
            self.ask_for_strip();
        }
        (0..n)
            .map(|index| {
                if let Some(held) = &self.strip[index] {
                    return Some(Arc::clone(&held.image));
                }
                let at = self.strip_secs(index);
                self.held_at(self.moment_near(at)?)
                    .map(|held| Arc::clone(&held.image))
            })
            .collect()
    }

    fn strip_secs(&self, index: usize) -> f64 {
        (index as f64 + 0.5) / self.strip.len().max(1) as f64 * self.total_secs
    }

    /// The shot card moment that stands for `film_secs`.
    fn moment_near(&self, film_secs: f64) -> Option<&Moment> {
        self.moments
            .iter()
            .find(|moment| film_secs < moment.part.1)
            .or(self.moments.last())
    }

    /// Adds the strip pictures whose place is too far from every shot card's own picture, so a
    /// long shot does not fill the strip with one picture.
    fn ask_for_strip(&mut self) {
        let Some(document) = self.document.clone() else {
            return;
        };
        let room = self.total_secs / self.strip.len().max(1) as f64 / 2.0;
        let mut asks = Vec::new();
        for index in 0..self.strip.len() {
            let film_secs = self.strip_secs(index);
            let Some(near) = self.moment_near(film_secs) else {
                return;
            };
            if (near.film_secs - film_secs).abs() <= room {
                continue;
            }
            let scene_start = near.film_secs - near.time_secs;
            let moment = Moment {
                shot_id: STRIP.to_string(),
                slot: index,
                scene_index: near.scene_index,
                time_secs: on_a_frame(&document, near.scene_index, film_secs - scene_start),
                film_secs,
                part: (film_secs, film_secs),
            };
            let key = self.strip[index].as_ref().and_then(|held| held.key.clone());
            asks.push((moment, key));
        }
        let mut desk = self.desk.lock();
        desk.pending.retain(|(moment, _)| moment.shot_id != STRIP);
        desk.pending.extend(asks);
    }

    /// Takes in what was made and what changed. Called on every draw of the window: with the
    /// same video and nothing made it compares two pointers. `playhead_secs` is in the shown
    /// scene. Pictures are made while `may_make` holds and something shows them: the timeline,
    /// or a strip drawn since the last call. Gives the job to start, if one is needed.
    pub(crate) fn plan(
        &mut self,
        document: &Arc<Document>,
        scene_index: usize,
        playhead_secs: f64,
        may_make: bool,
        timeline_shown: bool,
    ) -> Option<PictureDesk> {
        if !is_same(self.document.as_ref(), document) {
            self.set_document(document);
        }
        let strip_shown = std::mem::take(&mut self.strip_asked);
        if !strip_shown && !self.strip.is_empty() {
            self.strip.clear();
            self.ask_for_strip();
        }
        let go = may_make && (timeline_shown || strip_shown);
        let scene_start = self
            .moments
            .iter()
            .find(|moment| moment.scene_index == scene_index)
            .map_or(0.0, |moment| moment.film_secs - moment.time_secs);
        let mut desk = self.desk.lock();
        desk.playhead_secs = scene_start + playhead_secs;
        desk.go = go;
        let made = std::mem::take(&mut desk.made);
        let start = go && !desk.job_running && !desk.pending.is_empty();
        desk.job_running |= start;
        drop(desk);
        for made in made {
            self.keep(made);
        }
        start.then(|| self.desk.clone())
    }

    fn set_document(&mut self, document: &Arc<Document>) {
        let other_video = self
            .document
            .as_ref()
            .is_none_or(|old| old.id != document.id);
        self.document = Some(Arc::clone(document));
        (self.moments, self.total_secs) = moments(document);
        let mut old = std::mem::take(&mut self.held);
        for of_shot in self.moments.chunk_by(|a, b| a.shot_id == b.shot_id) {
            let (start, end) = (of_shot[0].part.0, of_shot[of_shot.len() - 1].part.1);
            let share = |at: f64| ((at - start) / (end - start).max(1e-6)) as f32;
            let mut shot = HeldShot {
                ends: of_shot.iter().map(|m| share(m.part.1)).collect(),
                held: of_shot.iter().map(|_| None).collect(),
            };
            let id = &of_shot[0].shot_id;
            if let Some(older) = old.remove(id).filter(|_| !other_video) {
                shot.take_from(older);
            }
            self.held.insert(id.clone(), shot);
        }
        if other_video {
            self.strip.clear();
        }
        let pending = self
            .moments
            .iter()
            .map(|moment| {
                let held = self.held_at(moment);
                (moment.clone(), held.and_then(|held| held.key.clone()))
            })
            .collect();
        {
            let mut desk = self.desk.lock();
            desk.document = Some(Arc::clone(document));
            desk.pending = pending;
        }
        self.ask_for_strip();
    }

    fn keep(&mut self, made: Made) {
        let same_video = self
            .document
            .as_ref()
            .is_some_and(|shown| shown.id == made.document.id);
        let current = is_same(self.document.as_ref(), &made.document);
        let place = if !same_video {
            None
        } else if made.shot_id == STRIP {
            // A strip place means something else once the film or the strip's length changed.
            current.then(|| self.strip.get_mut(made.slot)).flatten()
        } else {
            // A place means another moment once the film changed.
            (self.held.get_mut(&made.shot_id))
                .filter(|_| current)
                .and_then(|shot| shot.held.get_mut(made.slot))
        };
        // A stand-in never takes the place of a picture.
        let (image, key) = (made.image, made.key);
        if let Some(place) = place.filter(|place| key.is_some() || place.is_none()) {
            *place = Some(Held { image, key });
        }
    }

    /// The card place the stage's next frame can fill, if that place has no picture.
    pub(crate) fn free_picture(
        &self,
        document: &Arc<Document>,
        scene_index: usize,
        time_secs: f64,
    ) -> Option<FreePicture> {
        if !is_same(self.document.as_ref(), document) {
            return None;
        }
        let moment = self.moments.iter().find(|moment| {
            let scene_start = moment.film_secs - moment.time_secs;
            let film_secs = scene_start + time_secs;
            moment.scene_index == scene_index && (moment.part.0..moment.part.1).contains(&film_secs)
        })?;
        let held = self.held_at(moment);
        let exact = (moment.time_secs - time_secs).abs() * fps(document) < 0.5;
        if held.is_some_and(|held| held.key.is_some() || !exact) {
            return None;
        }
        Some(FreePicture {
            ask: ShotPictureAsk {
                shot_id: moment.shot_id.clone(),
                slot: moment.slot,
                scene_index,
                time_secs: moment.time_secs,
                held_key: None,
            },
            exact,
            desk: self.desk.clone(),
        })
    }
}

fn fps(document: &Document) -> f64 {
    document.fps.map_or(30.0, |fps| fps.as_f64()).max(1.0)
}

/// The start of the frame at `time_secs`, inside the scene: the moments the stage draws too.
fn on_a_frame(document: &Document, scene_index: usize, time_secs: f64) -> f64 {
    let fps = fps(document);
    let length = document.scenes[scene_index].duration;
    let last = ((length * fps).ceil() - 1.0).max(0.0);
    (time_secs * fps + 1e-3).floor().clamp(0.0, last) / fps
}

/// The moments to picture in a video, in film order, and the film's length. The shots are the
/// timeline's own: the storyboard's, laid over the main scene, or else one for each scene. A
/// video built as one scene has its cuts between the pictures.
fn moments(document: &Document) -> (Vec<Moment>, f64) {
    let mut shots = crate::live_bridge::storyboard_from_document(document);
    let half = MEMORY_LIMIT / 2;
    shots.truncate(half);
    let cuts = kino_agent::look::film_cuts(document);
    let main_scene = document.scenes.iter().position(|scene| !scene.is_component);
    let on_board = document.board.is_some();
    let film_secs: f64 = shots.iter().map(|shot| shot.duration_secs.max(0.2)).sum();
    let secs_each = PICTURE_SECS.max(film_secs / half as f64);
    let fewest = if cuts.is_empty() {
        (half / shots.len().max(1)).clamp(1, SLOTS)
    } else {
        1
    };
    let mut moments = Vec::new();
    let mut start = 0.0;
    for (index, shot) in shots.iter().enumerate() {
        let end = start + shot.duration_secs.max(0.2);
        let scene = if on_board { main_scene } else { Some(index) };
        if let Some(scene_index) = scene
            && scene_index < document.scenes.len()
        {
            let scene_start = if on_board { 0.0 } else { start };
            let mut slot = 0;
            let mut from = start;
            for to in cuts.iter().copied().filter(|cut| *cut < end).chain([end]) {
                let slots = (((to - from) / secs_each) as usize).max(fewest);
                let part = (to - from) / slots as f64;
                for _ in 0..slots {
                    let time = from + part / 2.0 - scene_start;
                    let time_secs = on_a_frame(document, scene_index, time);
                    moments.push(Moment {
                        shot_id: shot.id.clone(),
                        slot,
                        scene_index,
                        time_secs,
                        film_secs: scene_start + time_secs,
                        part: (from, from + part),
                    });
                    slot += 1;
                    from += part;
                }
                from = to;
            }
        }
        start = end;
    }
    (moments, start)
}

/// A frame shrunk to a shot picture's size, each pixel the average of the ones it covers.
/// Both are RGBA.
pub(crate) fn shrink(width: u32, height: u32, rgba: &[u8]) -> Option<RgbaFrameBuffer> {
    let (small_w, small_h, _) = kino_render_gpu::look::tile_size(
        f64::from(width),
        f64::from(height),
        SHOT_PICTURE_EDGE.min(width.max(height)),
    );
    let (width, height) = (width as usize, height as usize);
    if rgba.len() != width * height * 4 {
        return None;
    }
    let (columns, rows) = (small_w as usize, small_h as usize);
    let mut data = Vec::with_capacity(columns * rows * 4);
    for row in 0..rows {
        let top = row * height / rows;
        let bottom = ((row + 1) * height / rows).max(top + 1);
        for column in 0..columns {
            let left = column * width / columns;
            let right = ((column + 1) * width / columns).max(left + 1);
            let mut sum = [0_u32; 4];
            for y in top..bottom {
                let line = &rgba[(y * width + left) * 4..(y * width + right) * 4];
                for pixel in line.as_chunks::<4>().0 {
                    for (total, value) in sum.iter_mut().zip(pixel) {
                        *total += u32::from(*value);
                    }
                }
            }
            let count = ((bottom - top) * (right - left)) as u32;
            data.extend(sum.map(|total| (total / count) as u8));
        }
    }
    RgbaFrameBuffer::new(small_w, small_h, data).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moment(start: f64) -> Moment {
        Moment {
            shot_id: format!("shot-{start}"),
            slot: 0,
            scene_index: 0,
            time_secs: start + 0.5,
            film_secs: start + 0.5,
            part: (start, start + 1.0),
        }
    }

    fn video() -> Document {
        serde_json::from_value(serde_json::json!({
            "version": 1, "id": "film", "name": "Film", "scenes": []
        }))
        .expect("a document")
    }

    #[test]
    fn a_picture_moves_to_the_place_that_has_its_moment_after_an_edit() {
        let picture = |name: &str| {
            let image = rgba_to_render_image(1, 1, &[0; 4]).expect("an image");
            let key = Some(name.to_string());
            Some(Held { image, key })
        };
        let old = HeldShot {
            ends: vec![0.5, 1.0],
            held: vec![picture("first"), picture("second")],
        };
        let mut new = HeldShot {
            ends: vec![0.2, 0.4, 0.6, 0.8, 1.0],
            held: (0..5).map(|_| None).collect(),
        };
        new.take_from(old);
        let there = |place: usize| new.held[place].as_ref().and_then(|h| h.key.as_deref());
        assert_eq!((there(1), there(3)), (Some("first"), Some("second")));
        assert_eq!((new.place_at(0.0), new.place_at(1.0)), (0, 4));
    }

    /// Every place filled again and again, as edits do, and one asked moment for each place: a
    /// long film holds its limit, and a replaced picture is gone at once.
    #[test]
    fn a_long_film_edited_many_times_holds_a_limited_number_of_pictures() {
        let mut document = kino_schema::create_document();
        document.scenes = (0..600).map(|_| kino_schema::create_scene()).collect();
        document
            .scenes
            .iter_mut()
            .for_each(|scene| scene.duration = 9.0);
        let document = Arc::new(document);
        let mut pictures = ShotPictures::default();
        pictures.plan(&document, 0, 0.0, true, true);
        let places = pictures.moments.clone();
        assert!((100..=MEMORY_LIMIT).contains(&places.len()));
        let frame = RgbaFrameBuffer::new(1, 1, vec![0; 4]).expect("a frame");
        let mut made = Vec::new();
        for edit in 0..3 {
            for moment in &places {
                let ask = ShotPictureAsk {
                    shot_id: moment.shot_id.clone(),
                    slot: moment.slot,
                    scene_index: moment.scene_index,
                    time_secs: moment.time_secs,
                    held_key: None,
                };
                (pictures.desk).put(&document, ask, &frame, Some(edit.to_string()));
            }
            let desk = pictures.desk.lock();
            made.extend(desk.made.iter().map(|made| Arc::downgrade(&made.image)));
            drop(desk);
            pictures.plan(&document, 0, 0.0, true, true);
            let live = made.iter().filter(|image| image.strong_count() > 0).count();
            assert_eq!(live, places.len(), "after edit {edit}");
        }
    }

    #[test]
    fn the_picture_nearest_the_playhead_is_made_first() {
        let document = Arc::new(video());
        let desk = PictureDesk::default();
        {
            let mut desk = desk.lock();
            desk.document = Some(Arc::clone(&document));
            desk.pending = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0]
                .map(|start| (moment(start), None))
                .to_vec();
            desk.playhead_secs = 3.2;
            desk.go = true;
        }
        let next = || desk.next(&document).map(|ask| ask.shot_id);
        assert_eq!(next().as_deref(), Some("shot-3"), "under the playhead");
        assert_eq!(next().as_deref(), Some("shot-2"), "0.2 s away");
        assert_eq!(next().as_deref(), Some("shot-4"), "0.8 s away");
        // The playhead moved while the job runs: the next picture is near its new place.
        desk.lock().playhead_secs = 0.0;
        assert_eq!(next().as_deref(), Some("shot-0"));
        // A newer version of the video, or playback, ends the job.
        assert_eq!(desk.next(&Arc::new(video())), None);
        desk.lock().go = false;
        assert_eq!(next(), None);
        assert_eq!(desk.lock().pending.len(), 2);
    }
}
