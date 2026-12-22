//! Fills marked parts of a picture from what is around them with the LaMa model (Apache-2.0),
//! on this computer.

use std::path::Path;

use image::RgbImage;
use image::imageops::{FilterType, resize};
use ort::session::Session;
use ort::value::TensorRef;

use crate::MlError;
use crate::onnx::{OnnxRuntimeManager, OnnxSessionConfig};

/// The model works on square pictures this large.
const SIDE: usize = 512;

pub struct Inpainter {
    session: Session,
}

impl Inpainter {
    pub fn load(manager: &OnnxRuntimeManager, model: &Path) -> Result<Self, MlError> {
        // Its Fourier layers do not run on Core ML; four threads halve the wait.
        let config = OnnxSessionConfig {
            intra_threads: 4,
            use_coreml: false,
            ..OnnxSessionConfig::default()
        };
        Ok(Self {
            session: manager.load_session(model, Some(&config))?,
        })
    }

    /// An RGB picture with the marked pixels painted; the others come back as they were.
    pub fn paint(
        &mut self,
        width: usize,
        height: usize,
        rgb: &[u8],
        marked: &[bool],
    ) -> Result<Vec<u8>, MlError> {
        let picture = RgbImage::from_raw(width as u32, height as u32, rgb.to_vec())
            .filter(|_| marked.len() == width * height)
            .ok_or_else(|| MlError::InvalidInput("a picture and marks of one size".into()))?;
        let small = resize(&picture, SIDE as u32, SIDE as u32, FilterType::Triangle);
        let plane = SIDE * SIDE;
        let mut input = vec![0f32; 3 * plane];
        for (i, pixel) in small.pixels().enumerate() {
            for c in 0..3 {
                input[c * plane + i] = f32::from(pixel[c]) / 255.0;
            }
        }
        // Any marked pixel marks the smaller picture's pixel, so nothing of the hole leaks in.
        let mut mask = vec![0f32; plane];
        for (i, _) in marked.iter().enumerate().filter(|(_, m)| **m) {
            let (x, y) = (i % width, i / width);
            let ends = |v: usize, size: usize| {
                (v * SIDE / size, ((v + 1) * SIDE).div_ceil(size).min(SIDE))
            };
            let ((x0, x1), (y0, y1)) = (ends(x, width), ends(y, height));
            for row in y0..y1 {
                mask[row * SIDE + x0..row * SIDE + x1].fill(1.0);
            }
        }
        let failed = |e: ort::Error| MlError::Ml(format!("painting a hole failed: {e}"));
        let image = TensorRef::from_array_view(([1usize, 3, SIDE, SIDE], input.as_slice()))
            .map_err(failed)?;
        let mask = TensorRef::from_array_view(([1usize, 1, SIDE, SIDE], mask.as_slice()))
            .map_err(failed)?;
        let outputs = (self.session)
            .run(ort::inputs!["image" => image, "mask" => mask])
            .map_err(failed)?;
        let (_, data) = outputs[0].try_extract_tensor::<f32>().map_err(failed)?;
        if data.len() != 3 * plane {
            return Err(MlError::Ml("painting a hole gave another size".into()));
        }
        let painted = RgbImage::from_fn(SIDE as u32, SIDE as u32, |x, y| {
            let i = y as usize * SIDE + x as usize;
            image::Rgb([0, 1, 2].map(|c| data[c * plane + i].round().clamp(0.0, 255.0) as u8))
        });
        let painted = resize(
            &painted,
            width as u32,
            height as u32,
            FilterType::CatmullRom,
        );
        let mut out = rgb.to_vec();
        for (i, pixel) in painted.pixels().enumerate().filter(|(i, _)| marked[*i]) {
            out[i * 3..i * 3 + 3].copy_from_slice(&pixel.0);
        }
        Ok(out)
    }
}
