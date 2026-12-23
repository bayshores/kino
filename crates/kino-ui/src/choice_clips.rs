//! The pictures of the choices the agent asks about ("Pick an opening"), and one of them playing
//! on the big picture. Each choice of a sketch round is a short clip the engine already made
//! (`kino_agent::try_clips`); a thread of its own reads them, one at a time.
//!
//! A clip plays once, at its own pace, and stays on its last frame. The thread waits while
//! nothing is asked and ends with the round.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::time::Duration;

use gpui::RenderImage;
use kino_render_gpu::FfmpegPipeConfig;
use kino_render_gpu::ffmpeg_pipe::{FfmpegPipeDecoder, PipeDecodeOptions, probe_media};
use tokio::sync::mpsc;

use crate::shell::rgba_to_render_image;

/// Width of a choice's small picture.
const SMALL_W: u32 = 480;
/// The clips are drafts: no more than this is in them.
const LARGE_W: u32 = 1280;
const FPS: f64 = 24.0;

/// What the window asks of the thread.
enum Ask {
    /// Play this choice on the big picture, or only show it while motion is reduced.
    Play {
        index: usize,
        still: bool,
    },
    Stop,
}

/// What the thread sends back.
pub enum ChoiceFrame {
    /// The small picture of a choice.
    Small(usize, Arc<RenderImage>),
    /// The next picture of the playing choice.
    Large {
        index: usize,
        first: bool,
        image: Arc<RenderImage>,
    },
}

/// The clips of one round. Dropping it ends the thread.
pub struct ChoiceClips {
    asks: Sender<Ask>,
}

impl ChoiceClips {
    /// Starts reading `clips`, one file per choice in order; a file that is not there is a choice
    /// without a picture.
    pub fn start(clips: Vec<PathBuf>) -> (Self, mpsc::UnboundedReceiver<ChoiceFrame>) {
        let (asks, inbox) = channel();
        let (tx, rx) = mpsc::unbounded_channel();
        let started = std::thread::Builder::new()
            .name("kino-choices".to_string())
            .spawn(move || read(&clips, &inbox, &tx));
        if let Err(error) = started {
            eprintln!("kino: the choices cannot be read: {error}");
        }
        (Self { asks }, rx)
    }

    pub fn play(&self, index: usize, still: bool) {
        let _ = self.asks.send(Ask::Play { index, still });
    }

    pub fn stop(&self) {
        let _ = self.asks.send(Ask::Stop);
    }
}

fn read(clips: &[PathBuf], inbox: &Receiver<Ask>, tx: &mpsc::UnboundedSender<ChoiceFrame>) {
    let config = FfmpegPipeConfig::default();
    for (index, clip) in clips.iter().enumerate() {
        if let Some(small) = middle(&config, clip, SMALL_W)
            && let Some(image) = rgba_to_render_image(small.0, small.1, &small.2)
            && tx.send(ChoiceFrame::Small(index, image)).is_err()
        {
            return;
        }
    }
    let mut next = inbox.recv().ok();
    while let Some(ask) = next.take() {
        let Ask::Play { index, still } = ask else {
            next = inbox.recv().ok();
            continue;
        };
        let send = |first: bool, (width, height, rgba): Pixels| {
            let Some(image) = rgba_to_render_image(width, height, &rgba) else {
                return true;
            };
            let large = ChoiceFrame::Large {
                index,
                first,
                image,
            };
            tx.send(large).is_ok()
        };
        let Some(clip) = clips.get(index) else {
            next = inbox.recv().ok();
            continue;
        };
        if still {
            if let Some(picture) = middle(&config, clip, LARGE_W)
                && !send(true, picture)
            {
                return;
            }
            next = inbox.recv().ok();
            continue;
        }
        let opened = FfmpegPipeDecoder::open(
            &config,
            clip,
            &PipeDecodeOptions {
                width: Some(LARGE_W),
                fps: Some(FPS),
                ..PipeDecodeOptions::default()
            },
        );
        if let Ok(mut frames) = opened {
            let mut first = true;
            while let Ok(Some(frame)) = frames.read_next_frame() {
                // A newer ask takes over at once.
                match inbox.try_recv() {
                    Ok(ask) => {
                        next = Some(ask);
                        break;
                    }
                    Err(TryRecvError::Disconnected) => return,
                    Err(TryRecvError::Empty) => {}
                }
                if !send(first, (frame.width, frame.height, frame.data)) {
                    return;
                }
                first = false;
                match inbox.recv_timeout(Duration::from_secs_f64(1.0 / FPS)) {
                    Ok(ask) => {
                        next = Some(ask);
                        break;
                    }
                    Err(RecvTimeoutError::Disconnected) => return,
                    Err(RecvTimeoutError::Timeout) => {}
                }
            }
        }
        if next.is_none() {
            next = inbox.recv().ok();
        }
    }
}

type Pixels = (u32, u32, Vec<u8>);

/// The frame in the middle of a clip, where most openings have arrived.
/// The picture in the middle of a clip, `width` wide. Waits for ffmpeg: never on the window's
/// thread.
pub(crate) fn middle_picture(clip: &PathBuf, width: u32) -> Option<Arc<RenderImage>> {
    let (w, h, pixels) = middle(&FfmpegPipeConfig::default(), clip, width)?;
    crate::shell::rgba_to_render_image(w, h, &pixels)
}

fn middle(config: &FfmpegPipeConfig, clip: &PathBuf, width: u32) -> Option<Pixels> {
    if !clip.is_file() {
        return None;
    }
    let length = probe_media(config, clip).ok()?.duration_secs.unwrap_or(0.0);
    let options = PipeDecodeOptions {
        width: Some(width),
        start_secs: Some(length * 0.5),
        max_frames: Some(1),
        ..PipeDecodeOptions::default()
    };
    let mut frames = FfmpegPipeDecoder::open(config, clip, &options).ok()?;
    let frame = frames.read_next_frame().ok()??;
    Some((frame.width, frame.height, frame.data))
}
