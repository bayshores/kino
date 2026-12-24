//! What an agent points from: a clip's own picture under a grid of its percents, whole or close up
//! (`look {mode:"source", layer, t, crop:[x, y, w, h]}`). What it reads there goes as it is into
//! `cut_out {points}` and `track {point}`.

use kino_render_gpu::look::{CropRect, LookCanvas};
use kino_schema::Layer;
use serde_json::json;

use super::{Clip, LookAt, SOURCE_EDGE, Shot, bad};
use crate::{AgentError, ToolResponse};

/// The long side of a close-up.
const CLOSE_EDGE: f64 = 1000.0;
const LINE: [u8; 4] = [0xff, 0xff, 0xff, 0x70];
const SHADE: [u8; 4] = [0, 0, 0, 0x50];

/// Lines at round percents of the clip over a picture `width` x `height` at the canvas's top left
/// that shows `area` ([x, y, w, h] in %), each with its percent at the edge.
pub(super) fn percent_grid(canvas: &mut LookCanvas, (width, height): (u32, u32), area: [f64; 4]) {
    let [left, top, across, down] = area;
    let (width, height) = (f64::from(width), f64::from(height));
    // Room for a label on each line.
    let step = |share: f64, pixels: f64| {
        let fits = |step: &f64| pixels * step / share >= 34.0;
        [0.5, 1.0, 2.0, 5.0, 10.0]
            .into_iter()
            .find(fits)
            .unwrap_or(20.0)
    };
    let lines = |from: f64, share: f64, step: f64| {
        let first = (from / step).ceil() as usize;
        (first..)
            .map(move |n| n as f64 * step)
            .take_while(move |at| *at < from + share)
    };
    for at in lines(left, across, step(across, width)) {
        let x = ((at - left) / across * width) as f32;
        canvas.stroke_line(x, 0.0, x, height as f32, 3.0, SHADE, None);
        canvas.stroke_line(x, 0.0, x, height as f32, 1.0, LINE, None);
        canvas.draw_tile_badge(&format!("{at}"), x as u32, 13, 1);
    }
    for at in lines(top, down, step(down, height)) {
        let y = ((at - top) / down * height) as f32;
        canvas.stroke_line(0.0, y, width as f32, y, 3.0, SHADE, None);
        canvas.stroke_line(0.0, y, width as f32, y, 1.0, LINE, None);
        canvas.draw_tile_badge(&format!("{at}"), 0, y as u32 + 13, 1);
    }
}

impl LookAt<'_> {
    /// A part of the layer's file at that moment, large.
    pub(super) fn source_close_up(
        &self,
        clip: &Clip,
        layer: &Layer,
        time: f64,
        file_time: f64,
    ) -> Result<ToolResponse, AgentError> {
        let crop = &self.input["crop"];
        let area = serde_json::from_value::<[f64; 4]>(crop.clone())
            .ok()
            .filter(|[x, y, w, h]| *x >= 0.0 && *y >= 0.0 && *w >= 1.0 && *h >= 1.0)
            .filter(|[x, y, w, h]| x + w <= 100.0 && y + h <= 100.0)
            .ok_or_else(|| {
                bad(format!(
                    "crop for source is [x, y, w, h] in % of the clip's own picture (each at least 1, inside 0 to 100), not {crop}."
                ))
            })?;
        let doc = clip.document();
        let edge = clip
            .width
            .max(clip.height)
            .min(f64::from(SOURCE_EDGE) * 1.5) as u32;
        let file = self
            .draw(&doc, &[Shot::new(&doc.scenes[0], file_time)], |_| edge)?
            .remove(0);
        let part = |share: f64, side: u32| (share / 100.0 * f64::from(side)).round();
        let (w, h) = (
            part(area[2], file.width).max(2.0),
            part(area[3], file.height).max(2.0),
        );
        let scale = CLOSE_EDGE / w.max(h);
        let size = ((w * scale) as u32, (h * scale) as u32);
        let from = CropRect {
            x: part(area[0], file.width) as u32,
            y: part(area[1], file.height) as u32,
            width: w as u32,
            height: h as u32,
        };
        let mut canvas = LookCanvas::dark(size.0, size.1)?;
        canvas.draw_rgba(&file, Some(from), 0, 0, size.0, size.1)?;
        percent_grid(&mut canvas, size, area);
        let [x, y, w, h] = area;
        let name = self.name(&layer.id);
        let text = format!(
            "source {name} @{time}s: file {file_time} s, x {x}-{}%, y {y}-{}% of it. The numbers are % of the clip's own picture: use them as they are in cut_out {{points:[{{point:[x, y], at:{file_time}}}]}} or track {{point:[x, y], at:{file_time}}}",
            x + w,
            y + h
        );
        let extra = json!({
            "layer": name, "t": time, "file": clip.json(), "fileTime": file_time, "area": area,
        });
        self.answer("source", &[canvas.into_rgba()], text, extra)
    }
}
