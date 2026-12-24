//! `cut_out` for a drawn figure. Apple's Vision knows photos: on a drawing it misses hair, sleeves
//! and hands, or takes the wall behind along. So the shape it finds is only one voice here, beside
//! a model trained on drawings (`drawn_finder`). Their votes become one steady shape for the shot
//! (`drawn_shapes`), whose edge a second model redraws at full size (`drawn_edges`).

use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};

use kino_ml::transcribe::WhisperModelSpec;
use rayon::prelude::*;

use crate::core_model::{Area as Part, scaled};
use crate::cutout_matte::HALF;
use crate::cutout_mend::{Area, Mark};
use crate::cutout_pick::{pack, unpack};
use crate::drawn_edges::{ROOM, Refiner, cleaned, larger, recolor};
use crate::drawn_finder::Finder;
use crate::drawn_shapes::{SMALL, Settled, Shapes};
use crate::local_models::{LocalModel, NotYet};
use crate::mask_parts::{Parts, narrow, widen};
use crate::types::ServiceConfig;

/// How many frames are finished side by side.
const HANDS: usize = 4;

type Size = (usize, usize);

/// The two models for drawn figures (208 MB): one finds them, one redraws their edge.
pub(crate) const FIGURES: LocalModel = LocalModel {
    key: "drawn",
    title: "Drawn characters",
    does: "Cuts out cartoons and other drawn characters with cleaner edges.",
    name: "the model for drawn figures",
    folder: "kino/drawn-figures",
    setting: "KINO_DRAWN_DOWNLOAD",
    library: false,
    files: &[
        (
            "finder.mlpackage",
            WhisperModelSpec {
                file: "Manifest.json",
                url: "https://github.com/bayshores/kino/releases/download/drawn-figures-1/finder-Manifest.json",
                bytes: 617,
                sha256: "784cefbea888bff2db41bb6f5fc54d32be0d246a7b1fcfaa9974230db6284dbd",
            },
        ),
        (
            "finder.mlpackage/Data/com.apple.CoreML",
            WhisperModelSpec {
                file: "model.mlmodel",
                url: "https://github.com/bayshores/kino/releases/download/drawn-figures-1/finder-model.mlmodel",
                bytes: 250_646,
                sha256: "1d64efd4d6e795339e57217b45568346326b536cac73ba1a900a6abd0e80c316",
            },
        ),
        (
            "finder.mlpackage/Data/com.apple.CoreML/weights",
            WhisperModelSpec {
                file: "weight.bin",
                url: "https://github.com/bayshores/kino/releases/download/drawn-figures-1/finder-weight.bin",
                bytes: 119_266_624,
                sha256: "430e12fda7846d214d3504bc76eeb115436bfc7ab5ddb1accfd771eb1584f463",
            },
        ),
        (
            "refiner.mlpackage",
            WhisperModelSpec {
                file: "Manifest.json",
                url: "https://github.com/bayshores/kino/releases/download/drawn-figures-1/refiner-Manifest.json",
                bytes: 617,
                sha256: "af2559238d53a3af23f40e77d1fcba14951ff0808d924b2c36732da1d9f21b44",
            },
        ),
        (
            "refiner.mlpackage/Data/com.apple.CoreML",
            WhisperModelSpec {
                file: "model.mlmodel",
                url: "https://github.com/bayshores/kino/releases/download/drawn-figures-1/refiner-model.mlmodel",
                bytes: 230_285,
                sha256: "695c8bb340182ca8ff1fa229a946d514ca9ffb9a751bc8bf2b2b9f57f1c7627c",
            },
        ),
        (
            "refiner.mlpackage/Data/com.apple.CoreML/weights",
            WhisperModelSpec {
                file: "weight.bin",
                url: "https://github.com/bayshores/kino/releases/download/drawn-figures-1/refiner-weight.bin",
                bytes: 88_025_600,
                sha256: "fa01dcd434f546b8e5b4d60bb36303ae12ae0746760c5b346ff23262f41facff",
            },
        ),
    ],
};

/// Where the two models are, and the helper that runs them.
#[derive(Clone, Debug)]
pub(crate) struct Models {
    pub helper: PathBuf,
    pub finder: PathBuf,
    pub refiner: PathBuf,
}

impl Models {
    /// The models on this computer, fetched on first use.
    pub async fn ready(config: &ServiceConfig, helper: &Path) -> Result<Self, NotYet> {
        crate::local_models::ready(&FIGURES, config).await?;
        let home = FIGURES.home(&config.data_dir);
        Ok(Self {
            helper: helper.to_path_buf(),
            finder: home.join("finder.mlpackage"),
            refiner: home.join("refiner.mlpackage"),
        })
    }
}

/// A frame that is finished: its matte and its picture (blue, green, red and alpha).
pub(crate) struct Done {
    pub matte: Vec<u8>,
    pub picture: Vec<u8>,
    /// The matte is the drawn figure's. If not, no drawn figure was seen near this frame, and it is
    /// still the one kino found.
    pub redrawn: bool,
}

/// The frames of one run on their way through. A frame waits until the ones after it have voted;
/// its picture is not kept meanwhile but read again (`again`).
pub(crate) struct Drawn<R> {
    finder: Finder,
    refiner: Refiner,
    full: Size,
    small: Size,
    shapes: Shapes,
    /// The same pictures once more, from the run's first frame on.
    again: R,
    /// What `again` does not have of each waiting frame (`kept`).
    waiting: VecDeque<Vec<u8>>,
    pub marks: Vec<Mark>,
    /// The soft edge takes the figure's own color.
    recolors: bool,
    /// The frame that comes out next.
    next: usize,
}

impl<R: Read> Drawn<R> {
    pub fn open(
        models: &Models,
        full: Size,
        again: R,
        marks: Vec<Mark>,
        recolors: bool,
    ) -> Result<Self, String> {
        let small = Part::whole(full).fitted(SMALL);
        Ok(Self {
            finder: Finder::open(&models.helper, &models.finder)?,
            refiner: Refiner::open(&models.helper, &models.refiner)?,
            full,
            small,
            shapes: Shapes::new(small),
            again,
            waiting: VecDeque::new(),
            marks,
            recolors,
            next: 0,
        })
    }

    /// The next frame as kino found it. `give` takes the frames that are finished, a few at a time.
    pub fn push(
        &mut self,
        matte: &[u8],
        picture: &[u8],
        give: &mut impl FnMut(Vec<Done>) -> Result<(), String>,
    ) -> Result<(), String> {
        let (full, small) = (self.full, self.small);
        let mut less = vec![0u8; small.0 * small.1 * 4];
        scaled::<4>(
            picture,
            full.0,
            Part::whole(full),
            small,
            &mut less,
            small.0,
        );
        let shape = crate::cutout_outline::shrink(matte, full.0, full.1, small.0, small.1);
        let (finder, shapes) = (&mut self.finder, &self.shapes);
        let (votes, pair) = rayon::join(
            || finder.votes(picture, full, &shape, small),
            || shapes.compare(less),
        );
        self.shapes.push(pair, shape, votes?);
        self.waiting.push_back(kept(matte, picture));
        self.settle(false, give)
    }

    /// The shot is over: `give` takes the frames that still wait.
    pub fn end(
        &mut self,
        give: &mut impl FnMut(Vec<Done>) -> Result<(), String>,
    ) -> Result<(), String> {
        self.settle(true, give)?;
        self.shapes = Shapes::new(self.small);
        self.finder.forget();
        Ok(())
    }

    /// A frame of a shot that is not cut out.
    pub fn skip(&mut self) -> Result<(), String> {
        self.next += 1;
        self.picture().map(drop)
    }

    fn picture(&mut self) -> Result<Vec<u8>, String> {
        let mut picture = vec![0u8; self.full.0 * self.full.1 * 4];
        (self.again.read_exact(&mut picture))
            .map_err(|e| format!("FFmpeg gave fewer frames the second time: {e}"))?;
        Ok(picture)
    }

    fn settle(
        &mut self,
        over: bool,
        give: &mut impl FnMut(Vec<Done>) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut settled = self.shapes.settle(over);
        for (i, settled) in settled.iter_mut().enumerate() {
            if let Some(shape) = &mut settled.shape {
                follow_marks(
                    shape,
                    &settled.kino,
                    &mut self.marks,
                    self.next + i,
                    self.small,
                );
            }
        }
        // One area for all of them: the model sees the figure at one size.
        let on = |i: usize| {
            let mut shapes = settled.iter().filter_map(|s| s.shape.as_ref());
            shapes.any(|shape| shape[i] >= HALF)
        };
        let area = Part::around((0..self.small.0 * self.small.1).map(on), self.small.0)
            .map(|figure| with_room(figure, self.small, self.full));
        let (full, small, recolors) = (self.full, self.small, self.recolors);
        for some in settled.chunks(HANDS) {
            let mut redrawn = Vec::new();
            for Settled { shape, .. } in some {
                let (mut picture, kept) = (self.picture()?, self.waiting.pop_front());
                let matte = give_back(&kept.unwrap_or_default(), &mut picture);
                let edge = match (shape, area) {
                    (Some(shape), Some(area)) => {
                        let rough = larger(shape, small, full, area);
                        Some(self.refiner.redraw(&picture, full.0, area, &rough)?)
                    }
                    _ => None,
                };
                redrawn.push((edge, matte, picture));
            }
            self.next += some.len();
            let done = some
                .par_iter()
                .zip(redrawn)
                .map(|(settled, (edge, mut matte, mut picture))| {
                    let Some(shape) = &settled.shape else {
                        return Done {
                            matte,
                            picture,
                            redrawn: false,
                        };
                    };
                    matte.fill(0);
                    if let (Some(edge), Some(area)) = (edge, area) {
                        let edge = cleaned(edge, &picture, shape, small, full, area);
                        if recolors {
                            recolor(&mut picture, full.0, area, &edge);
                        }
                        let rows = matte.chunks_exact_mut(full.0).skip(area.y0);
                        for (row, edge) in rows.zip(edge.chunks_exact(area.size().0)) {
                            for (out, v) in row[area.x0..area.x1].iter_mut().zip(edge) {
                                *out = (v * 255.0).round() as u8;
                            }
                        }
                    }
                    Done {
                        matte,
                        picture,
                        redrawn: true,
                    }
                })
                .collect();
            give(done)?;
        }
        Ok(())
    }
}

/// The shape kino found, for a frame in which no drawn figure is seen, and the picture's alpha: it
/// may say who else is there (`clean_background::mark_others`), which the clip's file does not.
fn kept(matte: &[u8], picture: &[u8]) -> Vec<u8> {
    let alpha = picture.as_chunks::<4>().0.iter().map(|p| p[3]);
    pack(&matte.iter().copied().chain(alpha).collect::<Vec<_>>())
}

/// Gives the picture read again its alpha back; the shape kino found.
fn give_back(kept: &[u8], picture: &mut [u8]) -> Vec<u8> {
    let mut matte = Vec::new();
    unpack(kept, &mut matte);
    let alpha = matte.split_off(matte.len() / 2);
    for (pixel, alpha) in picture.as_chunks_mut::<4>().0.iter_mut().zip(alpha) {
        pixel[3] = alpha;
    }
    matte
}

/// The figure's part of the small picture with some room, in the full one.
fn with_room(figure: Part, small: Size, full: Size) -> Part {
    let to = |v: usize, small: usize, full: usize| v * full / small;
    Part {
        x0: to(figure.x0.saturating_sub(ROOM), small.0, full.0),
        y0: to(figure.y0.saturating_sub(ROOM), small.1, full.1),
        x1: to((figure.x1 + ROOM).min(small.0), small.0, full.0),
        y1: to((figure.y1 + ROOM).min(small.1), small.1, full.1),
    }
}

/// The agent's marks were followed in kino's own shape already. Where they were, the shape of the
/// drawn figure follows that one: in a box to keep, and at a point in the part there that only one
/// of the two shapes has. (A box to drop is cleared in the finished frame, `Mender::clear_boxes`.)
fn follow_marks(shape: &mut [u8], kino: &[u8], marks: &mut [Mark], frame: usize, (w, h): Size) {
    let percent = |i: usize| {
        let of = |v: usize, all: usize| (v as f64 + 0.5) * 100.0 / all as f64;
        [of(i % w, w), of(i / w, h)]
    };
    for mark in marks {
        if frame < mark.frames.0 || frame >= mark.frames.1 {
            continue;
        }
        let differs = |i: usize| (kino[i] >= HALF) == mark.keep && (shape[i] >= HALF) != mark.keep;
        let wrong: Vec<bool> = match mark.area {
            Area::Box(_) if !mark.keep => continue,
            Area::Box([x, y, bw, bh]) => (0..w * h)
                .map(|i| {
                    let at = percent(i);
                    let inside = at[0] >= x && at[0] < x + bw && at[1] >= y && at[1] < y + bh;
                    inside && differs(i)
                })
                .collect(),
            Area::Point([x, y]) => {
                let wrong: Vec<bool> = (0..w * h).map(differs).collect();
                // Without the slivers along the edge, where the two never agree.
                let parts = Parts::find(&widen(&narrow(&wrong, w, h, 1.0), w, h, 1.0), w, h);
                let at = |i: usize| {
                    let at = percent(i);
                    (at[0] - x).abs() <= 1.0 && (at[1] - y).abs() <= 1.0
                };
                let mut told = vec![false; parts.sizes.len()];
                for run in &parts.runs {
                    told[run.part] |= (run.start..run.end).any(at);
                }
                let mut near = vec![false; w * h];
                parts.paint(&mut near, |part| told[part].then_some(true));
                near = widen(&near, w, h, 2.0);
                near.iter_mut()
                    .zip(&wrong)
                    .for_each(|(near, wrong)| *near &= wrong);
                near
            }
        };
        mark.used |= wrong.contains(&true);
        for i in (0..w * h).filter(|i| wrong[*i]) {
            shape[i] = kino[i];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_read_again_still_says_who_else_is_there() {
        let (matte, others) = ([255, 0, 0], [0, 0, 255]);
        let clip = [9, 9, 9, 255].repeat(3);
        let mut picture = clip.clone();
        crate::clean_background::mark_others(&mut picture, Some(&others));
        let mut again = clip;
        assert_eq!(give_back(&kept(&matte, &picture), &mut again), matte);
        assert_eq!(again, picture);
    }

    #[test]
    fn a_mark_brings_back_or_drops_the_part_it_is_on() {
        let (w, h) = (100, 100);
        let square = |x0: usize, y0: usize| {
            move |i: usize| (x0..x0 + 10).contains(&(i % w)) && (y0..y0 + 10).contains(&(i / w))
        };
        let (body, hand, rope) = (square(40, 40), square(70, 40), square(10, 40));
        let drawn = |on: &dyn Fn(usize) -> bool| -> Vec<u8> {
            (0..w * h).map(|i| if on(i) { 255 } else { 0 }).collect()
        };
        // kino has the hand and, as marked, not the rope; the drawn figure has it the other way.
        let kino = drawn(&|i| body(i) || hand(i));
        let found = drawn(&|i| body(i) || rope(i));
        let mark = |keep, area| Mark {
            keep,
            area,
            frames: (0, 10),
            used: false,
        };
        let mut marks = [
            mark(true, Area::Point([75.0, 45.0])),
            mark(false, Area::Point([15.0, 45.0])),
            mark(false, Area::Point([45.0, 45.0])),
        ];
        let mut shape = found.clone();
        follow_marks(&mut shape, &kino, &mut marks, 3, (w, h));
        assert!(shape == kino);
        assert_eq!(marks.clone().map(|m| m.used), [true, true, false]);
        // Not in a frame the marks are not for.
        let mut shape = found.clone();
        follow_marks(&mut shape, &kino, &mut marks, 12, (w, h));
        assert!(shape == found);
    }
}
