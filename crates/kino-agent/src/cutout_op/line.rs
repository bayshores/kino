//! What happens to a cut-out's frames between Vision and the file, shot by shot.

use std::process::ChildStdout;

use super::*;
use crate::cutout_drawn::{Done, Drawn, Models};

/// A shot the copy plays for less than this many seconds is the end of one cut off, not the one with
/// the figure.
pub(super) const SHORT_SHOT: f64 = 0.4;

/// One shot of the part that is cut out: its frames [from, end), counted from the part's start.
pub(super) struct Shot {
    pub from: usize,
    pub end: usize,
    /// Its empty background, for a subject clip's edges.
    plate: Option<Plate>,
    /// It is cut out. In a shot without the figure the matte takes whatever stands out there, so
    /// nothing is shown.
    pub shows: bool,
}

/// The stage that redraws a drawn figure, and the decoder that reads the pictures once more for it.
pub(super) struct Redrawing {
    stage: Drawn<ChildStdout>,
    decode: Child,
}

impl Redrawing {
    pub fn open(job: &Job, models: &Models) -> Result<Self, String> {
        let mut decode = decoder(job)?;
        drain(&mut decode);
        let again = decode.stdout.take().ok_or("FFmpeg gave no output.")?;
        // A background keeps the clip's own pixels around the hole.
        let recolors = job.output == Output::Subject;
        let stage = Drawn::open(models, job.size, again, marks(job), recolors)?;
        Ok(Self { stage, decode })
    }
}

impl Drop for Redrawing {
    fn drop(&mut self) {
        let _ = self.decode.kill();
        let _ = self.decode.wait();
    }
}

/// The agent's marks with their frames counted from the part's first.
fn marks(job: &Job) -> Vec<Mark> {
    let first = job.first();
    (job.marks.iter())
        .map(|mark| Mark {
            frames: (
                mark.frames.0.saturating_sub(first),
                mark.frames.1.saturating_sub(first),
            ),
            ..mark.clone()
        })
        .collect()
}

/// The shots of the part, each looked at by itself. The figure is in one of them (`Job::figure`), or
/// in the next one with a subject when nothing is found there; nothing tells for sure that another
/// shot shows it again, so the others stay empty. The person engine takes only people, never
/// scenery, so it works in every shot.
pub(super) fn shots(job: &Job, picked: Option<&Picked>) -> Result<Vec<Shot>, String> {
    let subject = job.video && job.output == Output::Subject;
    let (first, end) = job.range.unwrap_or((0, job.clip_frames));
    let cuts: Vec<usize> = (job.cuts.iter().copied())
        .filter(|cut| job.video && *cut > first && *cut < end)
        .collect();
    let starts = std::iter::once(first).chain(cuts.iter().copied());
    let mut shots: Vec<Shot> = (starts.zip(cuts.iter().copied().chain([end])))
        .map(|(from, end)| Shot {
            from: from - first,
            end: end - first,
            plate: None,
            shows: job.figure.is_none() || cuts.is_empty(),
        })
        .collect();
    let part = |shot: &Shot| match cuts.is_empty() {
        true => job.range,
        false => Some((first + shot.from, first + shot.end)),
    };
    if let Some(figure) = job.figure.filter(|_| !cuts.is_empty()) {
        let at = figure.saturating_sub(first);
        let main = (shots.iter().position(|shot| at < shot.end)).unwrap_or(shots.len() - 1);
        let mut shown = main;
        for (k, shot) in shots.iter_mut().enumerate().skip(main) {
            let (plate, stays) = build_plate(job, picked, part(shot))?;
            if stays || k == main {
                shot.plate = plate.filter(|_| subject);
            }
            if stays {
                shown = k;
            }
            // A pick follows the object of its own shot.
            if stays || job.pick.is_some() {
                break;
            }
        }
        shots[shown].shows = true;
    } else if subject {
        for shot in &mut shots {
            shot.plate = build_plate(job, picked, part(shot))?.0;
        }
    }
    // The file may hold a frame more than its length says.
    shots.last_mut().expect("a shot").end = usize::MAX;
    Ok(shots)
}

/// How many frames of one cut-out are worked on side by side.
pub(super) const SIDE_BY_SIDE: usize = 6;

/// A frame's matte and its picture (BGRA).
pub(super) type Frame = (Vec<u8>, Vec<u8>);

/// What happens to the frames after Vision. Each frame's own work (its matte cleaned, its edge
/// keyed, finished and packed) runs side by side; what looks at the frames around it (steadied,
/// held, mended, filled, written) takes them in order.
pub(super) struct Line<'a> {
    job: &'a Job,
    /// The shot is cut out (`Shot::shows`).
    shows: bool,
    /// One for each frame side by side; none where the edge is not keyed.
    refiners: Vec<EdgeRefiner>,
    steadier: Steadier<Vec<u8>>,
    holder: Holder<Vec<u8>>,
    mender: Mender,
    redrawing: Option<Redrawing>,
    backdrop: Option<Backdrop<'static>>,
    to_encoder: Option<ChildStdin>,
    made: Made,
    seen: usize,
    soft: usize,
    emitted: usize,
}

impl<'a> Line<'a> {
    pub fn new(job: &'a Job, redrawing: Option<Redrawing>, to_encoder: Option<ChildStdin>) -> Self {
        let (w, h) = job.size;
        let backdrop = (job.output == Output::Background).then(|| {
            let painter = clean_background::painter(job.painter.clone());
            Backdrop::new(w, h, job.target.with_extension("frames"), painter)
        });
        Self {
            job,
            shows: true,
            refiners: Vec::new(),
            steadier: Steadier::new(w, h),
            holder: new_holder(job),
            mender: Mender::new(w, h, job.fps, job.holes > 0.0, marks(job)),
            redrawing,
            backdrop,
            to_encoder,
            made: Made {
                frames: 0,
                empty: 0,
                held: 0,
                blank: 0,
                left: Vec::new(),
                picked: None,
                repairs: Value::Null,
                filled: Value::Null,
                soft: 0.0,
                boxes: Vec::new(),
                outline: Vec::new(),
                outline_size: crate::cutout_outline::outline_size(w, h),
            },
            seen: 0,
            soft: 0,
            emitted: 0,
        }
    }

    /// Each shot by itself. A subject clip's edge is cleaned against the empty background of a
    /// still shot.
    pub fn start(&mut self, shot: &mut Shot) {
        let (w, h) = self.job.size;
        self.shows = shot.shows;
        self.refiners.clear();
        if self.job.video && self.job.output == Output::Subject {
            let plate = shot.plate.take();
            self.refiners = (0..SIDE_BY_SIDE)
                .map(|_| EdgeRefiner::new(w, h, plate.clone()))
                .collect();
        }
    }

    fn has_plate(&self) -> bool {
        self.refiners.first().is_some_and(EdgeRefiner::has_plate)
    }

    /// The refiner of each frame side by side, or none.
    fn hands(refiners: &mut [EdgeRefiner]) -> Vec<Option<&mut EdgeRefiner>> {
        let mut hands: Vec<_> = refiners.iter_mut().map(Some).collect();
        hands.resize_with(SIDE_BY_SIDE, || None);
        hands
    }

    /// The next frames of the shot, as Vision found them.
    pub fn take(&mut self, frames: Vec<Frame>) -> Result<(), String> {
        let (job, shows, (w, h)) = (self.job, self.shows, self.job.size);
        // Without a plate a hole is judged once every frame around it is known (`Mender`), so it
        // is not closed here.
        let holes = match self.has_plate() || job.output == Output::Outline {
            true => job.holes,
            false => 0.0,
        };
        let cleaned: Vec<Frame> = (frames.into_par_iter())
            .map(|(matte, picture)| {
                let cleaned = if shows {
                    let guide = luma_from_bgra(&picture);
                    clean_matte(&matte, &guide, w, h, job.refine, holes)
                } else {
                    vec![0u8; w * h]
                };
                (cleaned, picture)
            })
            .collect();
        let mut held = Vec::new();
        for (matte, picture) in cleaned {
            for (matte, picture) in self.steadier.push(matte, picture) {
                if job.drawn.is_none() {
                    self.account(&matte);
                }
                held.extend(self.holder.push(matte, picture));
            }
        }
        self.mend(held)
    }

    /// The shot is over: the frames still waiting come out.
    pub fn end(&mut self) -> Result<(), String> {
        let job = self.job;
        let mut held = Vec::new();
        for (matte, picture) in self.steadier.finish() {
            if job.drawn.is_none() {
                self.account(&matte);
            }
            held.extend(self.holder.push(matte, picture));
        }
        held.extend(self.holder.finish());
        if job.drawn.is_none() {
            self.made.held += self.holder.held;
        }
        self.steadier = Steadier::new(job.size.0, job.size.1);
        self.holder = new_holder(job);
        self.mend(held)?;
        let rest = self.mender.cut();
        self.emit(rest)?;
        if let Some(mut redrawing) = self.redrawing.take() {
            redrawing.stage.end(&mut |done| self.write(done))?;
            self.redrawing = Some(redrawing);
        }
        match (self.backdrop.as_mut(), self.to_encoder.as_mut()) {
            (Some(backdrop), Some(to)) => backdrop.shot_ends(to),
            _ => Ok(()),
        }
    }

    /// What was found, frame by frame in order (the receipt's counts, boxes and outline): Vision's
    /// shape, or the drawn figure's.
    fn account(&mut self, matte: &[u8]) {
        let (job, made, (w, h)) = (self.job, &mut self.made, self.job.size);
        let index = made.frames;
        made.frames += 1;
        job.progress.fetch_add(1, Ordering::Relaxed);
        if no_one(matte, job.followed()) {
            made.empty += 1;
        }
        if index.is_multiple_of(8) {
            let (s, f) = soft_counts(matte);
            self.seen += s;
            self.soft += f;
        }
        // A file's boxes are read from the frames it shows (`write`); an outline's here.
        if job.output == Output::Outline && index.is_multiple_of(BOX_STEP) {
            let (found, shape) = box_and_shape(matte, w, h);
            made.boxes.push((job.first() + index, found, shape));
        }
        if job.output == Output::Outline && index.is_multiple_of(job.step) {
            let (ow, oh) = made.outline_size;
            let small = crate::cutout_outline::shrink(matte, w, h, ow, oh);
            let traced = crate::cutout_outline::trace_outline(&small, ow, oh, job.points);
            made.outline.push((job.first() + index, traced));
        }
    }

    /// A subject clip's edge is keyed against the empty background (a held frame's own matte in
    /// and around its neighbor's when there is a plate). Holes and loose pieces are mended once
    /// the edge was keyed, a few frames later than it.
    fn mend(&mut self, held: Vec<HeldFrame<Vec<u8>>>) -> Result<(), String> {
        let (job, (w, h)) = (self.job, self.job.size);
        if job.output == Output::Outline && job.drawn.is_none() {
            return Ok(());
        }
        // A drawn figure grows once it is redrawn (`finished`).
        let grow = if job.drawn.is_none() { job.grow } else { 0.0 };
        let mut held = held.into_iter();
        loop {
            let some: Vec<_> = held.by_ref().take(SIDE_BY_SIDE).collect();
            if some.is_empty() {
                return Ok(());
            }
            let keyed: Vec<_> = (some.into_par_iter())
                .zip(Self::hands(&mut self.refiners))
                .map(|((matte, picture, own), refiner)| {
                    let Some(refiner) = refiner else {
                        return (matte.clone(), matte, Vec::new(), picture);
                    };
                    let grown = |m: &[u8]| finish_matte(m, w, h, grow, 0.0, 0.0);
                    let before = grown(&matte);
                    let mut yuv = Vec::new();
                    yuv_from_bgra(&picture, &mut yuv);
                    let after = match own.filter(|_| refiner.has_plate()) {
                        Some(own) => {
                            let mut own = grown(&own);
                            refiner.key(&yuv, &mut own, Some(&before));
                            own
                        }
                        None => {
                            let mut own = before.clone();
                            refiner.key(&yuv, &mut own, None);
                            own
                        }
                    };
                    (before, after, yuv, picture)
                })
                .collect();
            let plate = self.refiners.first().filter(|r| r.has_plate());
            let mut ready = Vec::new();
            for (before, after, yuv, picture) in keyed {
                let keyed = Keyed {
                    before,
                    after,
                    plate: plate.map(|refiner| (refiner, &yuv[..])),
                };
                ready.extend(self.mender.push(keyed, picture));
            }
            self.emit(ready)?;
        }
    }

    /// The mended frames go on: a drawn figure is redrawn first, which gives frames later than it
    /// takes them.
    fn emit(&mut self, ready: Vec<Frame>) -> Result<(), String> {
        let as_found = |(matte, picture)| Done {
            matte,
            picture,
            redrawn: false,
        };
        let Some(mut redrawing) = self.redrawing.take() else {
            return self.write(ready.into_iter().map(as_found).collect());
        };
        for frame in ready {
            if self.shows {
                let write = &mut |done| self.write(done);
                redrawing.stage.push(&frame.0, &frame.1, write)?;
            } else {
                redrawing.stage.skip()?;
                self.write(vec![as_found(frame)])?;
            }
        }
        self.redrawing = Some(redrawing);
        Ok(())
    }

    /// The finished frames go to the file (a background's wait until their shot is over: any of
    /// them may show what another hides).
    fn write(&mut self, mut ready: Vec<Done>) -> Result<(), String> {
        let (job, shows) = (self.job, self.shows);
        for (k, frame) in ready.iter_mut().enumerate() {
            self.mender.clear_boxes(&mut frame.matte, self.emitted + k);
        }
        if job.drawn.is_some() {
            for frame in &ready {
                self.account(&frame.matte);
            }
        }
        if job.output == Output::Outline {
            return Ok(());
        }
        let mut ready = ready.into_iter();
        loop {
            let some: Vec<_> = ready.by_ref().take(SIDE_BY_SIDE).collect();
            if some.is_empty() {
                return Ok(());
            }
            let from = self.emitted;
            let packed: Vec<_> = (some.into_par_iter())
                .zip(Self::hands(&mut self.refiners))
                .enumerate()
                .map(|(k, (frame, refiner))| {
                    // The box and shape of the frames the file shows (a held frame has its
                    // neighbor's).
                    let found = (from + k)
                        .is_multiple_of(BOX_STEP)
                        .then(|| box_and_shape(&frame.matte, job.size.0, job.size.1));
                    let blank = no_one(&frame.matte, job.followed());
                    (blank, found, finished(job, refiner, frame, shows))
                })
                .collect();
            for (blank, found, bytes) in packed {
                self.made.blank += usize::from(blank);
                if let Some((found, shape)) = found {
                    self.made
                        .boxes
                        .push((job.first() + self.emitted, found, shape));
                }
                self.emitted += 1;
                let Some(to) = self.to_encoder.as_mut() else {
                    continue;
                };
                match self.backdrop.as_mut() {
                    Some(backdrop) if shows => backdrop.push(&bytes, to)?,
                    Some(backdrop) => backdrop.skip(to)?,
                    None => to
                        .write_all(&bytes)
                        .map_err(|e| format!("FFmpeg stopped taking frames: {e}"))?,
                }
            }
        }
    }

    /// The run is over after `taken` frames: the encoder gets no more, and this is what was made.
    pub fn done(mut self, shots: &[Shot], taken: usize) -> Made {
        let (job, first, mut made) = (self.job, self.job.first(), self.made);
        if let Some(backdrop) = &self.backdrop {
            made.filled = clean_background::facts(&backdrop.filled, first, job.fps);
        }
        // The shots without the figure are said as such, not as frames it was lost in.
        made.left = (shots.iter())
            .filter(|shot| !shot.shows && shot.from < taken)
            .map(|shot| [first + shot.from, first + shot.end.min(taken)])
            .collect();
        let left: usize = made.left.iter().map(|[from, end]| end - from).sum();
        made.empty = made.empty.saturating_sub(left);
        made.blank = made.blank.saturating_sub(left);
        if let Some(redrawing) = &self.redrawing {
            for (mark, again) in (self.mender.marks.iter_mut()).zip(&redrawing.stage.marks) {
                mark.used |= again.used;
            }
        }
        made.repairs = repairs_facts(&mut self.mender, first, job.fps);
        if self.redrawing.is_some() {
            // What was mended in Vision's shape says nothing about the one drawn after it.
            made.repairs = json!({ "unused": made.repairs["unused"] });
        }
        if self.seen > 0 {
            made.soft = (1000.0 * self.soft as f64 / self.seen as f64).round() / 1000.0;
        }
        made
    }
}

/// A file's frames hold the last good shape where Vision lost the subject (an outline holds and
/// fades on its own).
fn new_holder(job: &Job) -> Holder<Vec<u8>> {
    match job.output {
        Output::Outline => Holder::new(0, 0),
        _ => Holder::new(job.size.0, job.size.1),
    }
}

/// One frame as the file holds it, from its mended matte.
fn finished(job: &Job, refiner: Option<&mut EdgeRefiner>, frame: Done, shows: bool) -> Vec<u8> {
    let (w, h) = job.size;
    let Done {
        mut matte,
        mut picture,
        redrawn,
    } = frame;
    // A redrawn edge is clean and has its own color.
    let finished = match refiner.filter(|_| !redrawn) {
        // A subject clip (writeSubjectVideo): grown and keyed before (`mend`), its edge pixels
        // recolored, smoothed against the picture when there is a plate, then made crisp,
        // feathered and its open edges finished.
        Some(refiner) => {
            refiner.color(&mut picture, &matte);
            if job.refine > 0.0 && refiner.has_plate() {
                let luma = luma_from_bgra(&picture);
                matte = refine_edges(&matte, &luma, w, h, job.refine);
                // The smoothing closes the way into a notch of the key: what stays is a slip.
                if job.holes > 0.0 {
                    matte = fill_holes(&matte, w, h, SLIP);
                }
            }
            if job.crisp {
                crispen(&mut matte);
            }
            if job.drawn.is_some() {
                matte = finish_matte(&matte, w, h, job.grow, 0.0, 0.0);
            }
            finish_subject(&matte, w, h, job.grow, job.feather, job.open_edges)
        }
        None => {
            if job.crisp {
                crispen(&mut matte);
            }
            finish_matte(&matte, w, h, job.grow, job.feather, job.open_edges)
        }
    };
    let mut out = Vec::with_capacity(w * h * 4);
    match job.output {
        Output::Matte => out.extend(
            finished
                .iter()
                .map(|v| if job.invert { 255 - v } else { *v }),
        ),
        Output::Subject => {
            for (p, m) in picture.as_chunks::<4>().0.iter().zip(&finished) {
                let alpha = (u32::from(p[3]) * u32::from(*m) + 127) / 255;
                out.extend([p[2], p[1], p[0], alpha as u8]);
            }
        }
        Output::Silhouette => {
            for m in &finished {
                out.extend([job.color[0], job.color[1], job.color[2], *m]);
            }
        }
        Output::Background if shows => out = clean_background::holed(&picture, &finished, w, h),
        Output::Background | Output::Outline => {}
    }
    out
}
