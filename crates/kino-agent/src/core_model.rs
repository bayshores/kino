//! A Core ML model that looks at square pictures or reads numbers, run on the graphics chip by the
//! kino-cutout helper (`--run`). One process per model; it stops when this is dropped.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::thread::JoinHandle;

use rayon::prelude::*;

pub(crate) struct Model {
    child: Child,
    to: Option<ChildStdin>,
    from: ChildStdout,
    said: Option<JoinHandle<String>>,
}

impl Model {
    pub fn open(helper: &Path, package: &Path) -> Result<Self, String> {
        let mut child = Command::new(helper)
            .args(["--run", "--model"])
            .arg(package)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("The kino-cutout helper did not start: {e}"))?;
        let said = child.stderr.take().map(|mut err| {
            std::thread::spawn(move || {
                let mut text = String::new();
                let _ = err.read_to_string(&mut text);
                text
            })
        });
        let (Some(to), Some(from)) = (child.stdin.take(), child.stdout.take()) else {
            return Err("The kino-cutout helper took no input.".into());
        };
        Ok(Self {
            child,
            to: Some(to),
            from,
            said,
        })
    }

    /// Shows the model pictures of `side` x `side` pixels (blue, green, red and a mask, one byte
    /// each) and gives its `N` answers.
    pub fn ask<const N: usize>(
        &mut self,
        side: usize,
        pictures: &[u8],
    ) -> Result<[Halves; N], String> {
        self.answers(&[&(side as u32).to_le_bytes(), pictures])
    }

    /// Gives a model that takes no pictures its numbers.
    pub fn read(&mut self, numbers: &Halves) -> Result<Halves, String> {
        self.answers(&[&numbers.0]).map(|[answer]| answer)
    }

    fn answers<const N: usize>(&mut self, request: &[&[u8]]) -> Result<[Halves; N], String> {
        self.exchange(request).map_err(|e| {
            self.to = None;
            let said = (self.said.take()).and_then(|said| said.join().ok());
            format!(
                "A model on this computer stopped ({e}): {}",
                said.unwrap_or_default().trim()
            )
        })
    }

    fn exchange<const N: usize>(&mut self, request: &[&[u8]]) -> std::io::Result<[Halves; N]> {
        let to = self.to.as_mut().ok_or(std::io::ErrorKind::BrokenPipe)?;
        for bytes in request {
            to.write_all(bytes)?;
        }
        let mut answers = [const { Halves(Vec::new()) }; N];
        for answer in &mut answers {
            let mut size = [0; 4];
            self.from.read_exact(&mut size)?;
            answer.0.resize(u32::from_le_bytes(size) as usize, 0);
            self.from.read_exact(&mut answer.0)?;
        }
        Ok(answers)
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        self.to = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Half floats as a model reads and writes them.
pub(crate) struct Halves(Vec<u8>);

impl Halves {
    pub fn of(values: &[f32]) -> Self {
        let bytes = |v: &f32| half::f16::from_f32(*v).to_le_bytes();
        Self(values.iter().flat_map(bytes).collect())
    }

    pub fn len(&self) -> usize {
        self.0.len() / 2
    }

    pub fn at(&self, i: usize) -> f32 {
        half::f16::from_le_bytes([self.0[2 * i], self.0[2 * i + 1]]).to_f32()
    }

    pub fn floats(&self) -> Vec<f32> {
        (0..self.len()).map(|i| self.at(i)).collect()
    }
}

/// A part of a picture, in its pixels; `x1` and `y1` are just outside.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Area {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
}

impl Area {
    pub fn whole((w, h): (usize, usize)) -> Self {
        Self {
            x0: 0,
            y0: 0,
            x1: w,
            y1: h,
        }
    }

    pub fn size(&self) -> (usize, usize) {
        (self.x1 - self.x0, self.y1 - self.y0)
    }

    /// The size this area gets when its long side becomes `long`.
    pub fn fitted(&self, long: usize) -> (usize, usize) {
        let (w, h) = self.size();
        let to = |side: usize| ((side * long) as f64 / w.max(h) as f64).round().max(1.0) as usize;
        (to(w), to(h))
    }

    /// The smallest area around the pixels that are on.
    pub fn around(mask: impl Iterator<Item = bool>, w: usize) -> Option<Self> {
        let mut found: Option<Self> = None;
        for i in mask.enumerate().filter_map(|(i, on)| on.then_some(i)) {
            let (x, y) = (i % w, i / w);
            let area = found.get_or_insert(Self {
                x0: x,
                y0: y,
                x1: x + 1,
                y1: y + 1,
            });
            area.x0 = area.x0.min(x);
            area.x1 = area.x1.max(x + 1);
            area.y1 = y + 1;
        }
        found
    }
}

/// An area of a picture `w` pixels wide with `C` bytes a pixel, scaled to `to`: each new pixel is
/// the mean of the ones it covers. It is written into the top left of `out`, `side` pixels wide.
pub(crate) fn scaled<const C: usize>(
    picture: &[u8],
    w: usize,
    area: Area,
    to: (usize, usize),
    out: &mut [u8],
    side: usize,
) {
    let covered = |from: usize, long: usize, to: usize| -> Vec<(usize, usize)> {
        let step = long as f64 / to as f64;
        (0..to)
            .map(|i| {
                let start = (i as f64 * step).round() as usize;
                let end = ((i + 1) as f64 * step).round() as usize;
                let near = ((i as f64 + 0.5) * step) as usize;
                let (start, end) = if end > start {
                    (start, end)
                } else {
                    (near, near + 1)
                };
                (from + start, from + end.min(long))
            })
            .collect()
    };
    let (long_x, long_y) = area.size();
    let (columns, rows) = (
        covered(area.x0, long_x, to.0),
        covered(area.y0, long_y, to.1),
    );
    (out.par_chunks_exact_mut(side * C).zip(rows)).for_each(|(out, (y0, y1))| {
        for (out, (x0, x1)) in out.as_chunks_mut::<C>().0.iter_mut().zip(&columns) {
            let mut sums = [0u32; C];
            for y in y0..y1 {
                for pixel in picture[(y * w + x0) * C..(y * w + x1) * C]
                    .as_chunks::<C>()
                    .0
                {
                    for (sum, value) in sums.iter_mut().zip(pixel) {
                        *sum += u32::from(*value);
                    }
                }
            }
            let count = ((y1 - y0) * (x1 - x0)) as u32;
            for (out, sum) in out.iter_mut().zip(sums) {
                *out = ((sum + count / 2) / count) as u8;
            }
        }
    });
}
