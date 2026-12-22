//! Draws the video's frames for the stage on a thread of its own, with the same renderer and
//! media the export uses. The window asks for the frame at the playhead; only the newest ask is
//! drawn, so scrubbing and playback never queue up work or hold up the window.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use gpui::RenderImage;
use kino_agent::stage_media::StageMedia;
use kino_render_gpu::{GpuCompositor, RenderFrameOptions};
use kino_schema::Document;
use kino_store::MediaLibrary;
use tokio::sync::mpsc;

use crate::light_field::{Melt, StageFade, spill_color};
use crate::shell::{bgra_to_render_image, rgba_to_bgra, rgba_to_render_image};
use crate::shot_pictures::FreePicture;

/// Heights the stage is drawn at. A few fixed steps, so a panel that glides open does not ask
/// for a new size on every frame.
const DRAW_HEIGHTS: [u32; 4] = [360, 540, 720, 1080];
/// Clips nobody asked a frame of in this long are closed.
const IDLE_CLOSE: Duration = Duration::from_secs(3);

/// One frame to draw.
#[derive(Clone)]
pub struct FrameAsk {
    pub document: Arc<Document>,
    pub time_secs: f64,
    /// Height of the picture on screen, in physical pixels.
    pub shown_height: f32,
    /// The scene shown on the stage (index into `document.scenes`).
    pub scene_index: usize,
    /// Drawn at the project's own size instead of the nearest sharp step (`o`).
    pub full_quality: bool,
    /// The edges that fade, so the frame melts into the light behind the window.
    pub fade: StageFade,
    /// The shot card this frame is also a picture for.
    pub shot_picture: Option<FreePicture>,
}

/// The size to draw a scene at: its own size at full quality, else the smallest sharp step.
pub fn ask_size(width: u32, height: u32, shown_height: f32, full_quality: bool) -> (u32, u32) {
    if full_quality {
        (width.max(1), height.max(1))
    } else {
        draw_size(width, height, shown_height)
    }
}

/// What the drawing thread sends back.
pub enum StageFrame {
    Drawn {
        image: Arc<RenderImage>,
        project_id: String,
        /// The edge color of a frame drawn with melted edges.
        spill: Option<[u8; 3]>,
    },
    /// The frame just drawn was also kept as a shot card's small picture.
    ShotPictureKept,
    /// Something on this frame could not be drawn, in one plain sentence.
    Problem(String),
}

#[derive(Default)]
struct Board {
    ask: Option<FrameAsk>,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    board: Mutex<Board>,
    rang: Condvar,
}

impl Shared {
    fn board(&self) -> MutexGuard<'_, Board> {
        self.board.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Handle to the drawing thread. The thread ends when this is dropped.
pub struct StagePainter {
    shared: Arc<Shared>,
}

impl StagePainter {
    pub fn start(library: MediaLibrary) -> (Self, mpsc::UnboundedReceiver<StageFrame>) {
        let shared = Arc::new(Shared::default());
        let (tx, rx) = mpsc::unbounded_channel();
        let worker = Arc::clone(&shared);
        let started = std::thread::Builder::new()
            .name("kino-stage".to_string())
            .spawn(move || paint(&worker, &library, &tx));
        if let Err(error) = started {
            eprintln!("kino: the stage cannot draw: {error}");
        }
        (Self { shared }, rx)
    }

    /// Asks for a frame in place of any frame not drawn yet.
    pub fn ask(&self, ask: FrameAsk) {
        self.shared.board().ask = Some(ask);
        self.shared.rang.notify_one();
    }
}

impl Drop for StagePainter {
    fn drop(&mut self) {
        self.shared.board().closed = true;
        self.shared.rang.notify_one();
    }
}

/// The size to draw a project at so it is sharp at `shown_height`, never over its own size.
pub fn draw_size(width: u32, height: u32, shown_height: f32) -> (u32, u32) {
    let (width, height) = (width.max(1), height.max(1));
    // The steps are for a wide picture; a tall one is measured on its short side too.
    let short = width.min(height) as f32;
    let shown_short = shown_height * short / height as f32;
    let step = DRAW_HEIGHTS
        .into_iter()
        .find(|step| *step as f32 >= shown_short)
        .unwrap_or(DRAW_HEIGHTS[DRAW_HEIGHTS.len() - 1]);
    let scale = (step as f32 / short).min(1.0);
    let side = |value: u32| ((value as f32 * scale).round() as u32).max(1);
    (side(width), side(height))
}

fn paint(shared: &Shared, library: &MediaLibrary, tx: &mpsc::UnboundedSender<StageFrame>) {
    let mut compositor: Option<GpuCompositor> = None;
    let mut media = StageMedia::new(library);
    let mut prepared: Option<Arc<Document>> = None;
    let mut told: Vec<String> = Vec::new();

    loop {
        let mut board = shared.board();
        let mut open = prepared.is_some();
        let mut ask = loop {
            if board.closed {
                return;
            }
            if let Some(ask) = board.ask.take() {
                break ask;
            }
            if open {
                let (next, waited) = shared
                    .rang
                    .wait_timeout(board, IDLE_CLOSE)
                    .unwrap_or_else(PoisonError::into_inner);
                board = next;
                if waited.timed_out() && board.ask.is_none() {
                    media.close_clips();
                    open = false;
                }
            } else {
                board = shared
                    .rang
                    .wait(board)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };
        drop(board);

        let same = prepared
            .as_ref()
            .is_some_and(|doc| Arc::ptr_eq(doc, &ask.document));
        if !same
            && prepared
                .as_ref()
                .is_none_or(|doc| doc.id != ask.document.id)
        {
            media = StageMedia::new(library);
        }
        if compositor.is_none() {
            match GpuCompositor::new() {
                Ok(made) => compositor = Some(made),
                Err(error) => {
                    tell(
                        tx,
                        &mut told,
                        vec![format!("The video cannot be drawn: {error}")],
                    );
                    continue;
                }
            }
        }
        let Some(compositor) = compositor.as_mut() else {
            continue;
        };
        if !same {
            media.forget_problems();
            media.prepare(compositor, &ask.document);
            prepared = Some(Arc::clone(&ask.document));
        }
        let mut problems = match draw(compositor, &media, &ask) {
            Ok(Some((width, height, rgba))) => {
                let shown = if ask.fade.melt != Melt::None {
                    melted_picture(width, height, rgba_to_bgra(&rgba), ask.fade)
                        .map(|(image, spill)| (image, Some(spill)))
                } else {
                    rgba_to_render_image(width, height, &rgba).map(|image| (image, None))
                };
                let sent = shown.map(|(image, spill)| {
                    tx.send(StageFrame::Drawn {
                        image,
                        project_id: ask.document.id.clone(),
                        spill,
                    })
                });
                if matches!(sent, Some(Err(_))) {
                    return;
                }
                if let Some(free) = ask.shot_picture.take()
                    && keep_shot_picture(library, &ask.document, free, (width, height, &rgba))
                {
                    let _ = tx.send(StageFrame::ShotPictureKept);
                }
                Vec::new()
            }
            Ok(None) => Vec::new(),
            Err(error) => vec![format!("This frame cannot be drawn: {error}")],
        };
        problems.extend(media.problems());
        tell(tx, &mut told, problems);
    }
}

/// Shrinks the stage's frame for a shot card. `false`: it could not be used.
fn keep_shot_picture(
    library: &MediaLibrary,
    document: &Arc<Document>,
    free: FreePicture,
    (width, height, rgba): (u32, u32, &[u8]),
) -> bool {
    let Some(small) = crate::shot_pictures::shrink(width, height, rgba) else {
        return false;
    };
    let key = if free.exact {
        kino_agent::look::keep_shot_picture(library, document, &free.ask, &small)
    } else {
        None
    };
    free.desk.put(document, free.ask, &small, key);
    true
}

/// Sends each problem once, until it is gone.
fn tell(tx: &mpsc::UnboundedSender<StageFrame>, told: &mut Vec<String>, now: Vec<String>) {
    for problem in now.iter().filter(|p| !told.contains(p)) {
        let _ = tx.send(StageFrame::Problem(problem.clone()));
    }
    *told = now;
}

/// A picture whose edges fade to nothing as `fade` says, and the color of its right and bottom
/// edge. `bgra` are the picture's own bytes.
pub(crate) fn melted_picture(
    width: u32,
    height: u32,
    mut bgra: Vec<u8>,
    fade: StageFade,
) -> Option<(Arc<RenderImage>, [u8; 3])> {
    let (w, h) = (width as usize, height as usize);
    // The color is worked out per channel, so its order is the bytes' order.
    let [blue, green, red] = spill_color(&bgra, w, h);
    fade.apply(&mut bgra, w, h);
    Some((
        bgra_to_render_image(width, height, bgra)?,
        [red, green, blue],
    ))
}

/// One frame's width, height and RGBA pixels, or `None` when its scene is gone.
type Pixels = (u32, u32, Vec<u8>);

fn draw(
    compositor: &mut GpuCompositor,
    media: &StageMedia,
    ask: &FrameAsk,
) -> Result<Option<Pixels>, kino_render_gpu::RenderError> {
    let Some(scene) = ask.document.scenes.get(ask.scene_index) else {
        return Ok(None);
    };
    let (width, height) = ask_size(
        scene.width as u32,
        scene.height as u32,
        ask.shown_height,
        ask.full_quality,
    );
    let fps = ask.document.fps.map_or(30.0, |fps| fps.as_f64());
    let options = RenderFrameOptions {
        width: Some(width),
        height: Some(height),
        fps,
        frame_index: (ask.time_secs * fps).round().max(0.0) as u32,
        ..RenderFrameOptions::default()
    };
    let rgba = compositor.render_frame_rgba(
        &ask.document,
        &scene.id,
        ask.time_secs.max(0.0),
        &options,
        Some(media),
    )?;
    Ok(Some((width, height, rgba)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stage_draws_at_the_smallest_step_that_is_sharp() {
        assert_eq!(draw_size(1920, 1080, 600.0), (1280, 720));
        assert_eq!(draw_size(1920, 1080, 300.0), (640, 360));
        assert_eq!(draw_size(3840, 2160, 2000.0), (1920, 1080));
        assert_eq!(draw_size(1080, 1920, 1100.0), (720, 1280));
        assert_eq!(draw_size(320, 180, 900.0), (320, 180), "never enlarged");
    }

    #[test]
    fn a_full_quality_frame_is_drawn_at_the_projects_own_size() {
        assert_eq!(ask_size(1920, 1080, 300.0, true), (1920, 1080));
        assert_eq!(ask_size(3840, 2160, 300.0, true), (3840, 2160));
        assert_eq!(ask_size(1920, 1080, 300.0, false), (640, 360));
    }

    #[test]
    fn a_melted_picture_gives_its_edge_color_as_red_green_blue() {
        let bgra = [0, 32, 64, 255].repeat(320 * 180);
        let corner = StageFade {
            melt: Melt::Corner,
            ..StageFade::default()
        };
        let (image, spill) = melted_picture(320, 180, bgra.clone(), corner).expect("a picture");
        assert_eq!(spill, [64, 32, 0]);
        let grown = StageFade {
            open: StageFade::STEPS,
            ..corner
        };
        let (whole, _) = melted_picture(320, 180, bgra, grown).expect("a picture");
        let whole = whole.as_bytes(0).expect("bytes");
        assert!(
            whole.iter().skip(3).step_by(4).all(|alpha| *alpha == 255),
            "a film over the whole window has no soft edge"
        );
        let bytes = image.as_bytes(0).expect("bytes");
        assert_eq!(bytes[..4], [0, 32, 64, 255], "the top left corner stays");
        assert!(
            bytes[bytes.len() - 1] < 8,
            "the bottom right corner is gone"
        );
    }
}
