//! The pictures of the choices the agent asks about ("Pick an opening"), and one of them playing
//! on the big picture. Each choice of a sketch round is a short clip the engine already made
//! (`kino_agent::try_clips`); a thread of its own reads them, one at a time.
//!
//! A clip plays once, at its own pace, and stays on its last frame. The thread waits while
//! nothing is asked and ends with the round. A filmed clip the person looks at (`watch`) plays
//! over and over instead.

use std::path::{Path, PathBuf};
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

/// What happens after a clip's last frame.
#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    /// It stays, and the choices have small pictures too.
    Stays,
    Repeats,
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
        Self::spawn(clips, End::Stays)
    }

    /// Plays one clip over and over until this is dropped, or only shows a picture of it.
    pub fn watch(clip: PathBuf, still: bool) -> (Self, mpsc::UnboundedReceiver<ChoiceFrame>) {
        let (clips, frames) = Self::spawn(vec![clip], End::Repeats);
        clips.play(0, still);
        (clips, frames)
    }

    fn spawn(clips: Vec<PathBuf>, end: End) -> (Self, mpsc::UnboundedReceiver<ChoiceFrame>) {
        let (asks, inbox) = channel();
        let (tx, rx) = mpsc::unbounded_channel();
        let started = std::thread::Builder::new()
            .name("kino-choices".to_string())
            .spawn(move || read(&clips, end, &inbox, &tx));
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

fn read(
    clips: &[PathBuf],
    end: End,
    inbox: &Receiver<Ask>,
    tx: &mpsc::UnboundedSender<ChoiceFrame>,
) {
    let config = FfmpegPipeConfig::default();
    let small = if end == End::Stays { clips } else { &[] };
    for (index, clip) in small.iter().enumerate() {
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
        let mut first = true;
        loop {
            let shown = match play_once(&config, clip, inbox, |pixels| {
                send(std::mem::take(&mut first), pixels)
            }) {
                Played::Asked(ask) => {
                    next = Some(ask);
                    break;
                }
                Played::Gone => return,
                Played::Out(shown) => shown,
            };
            // A clip that cannot be read is not tried again.
            if end == End::Stays || shown == 0 {
                break;
            }
        }
        if next.is_none() {
            next = inbox.recv().ok();
        }
    }
}

/// How one play of a clip ended.
enum Played {
    /// To its end, after this many frames.
    Out(usize),
    Asked(Ask),
    Gone,
}

/// Plays a clip at its own pace, unless something newer is asked for.
fn play_once(
    config: &FfmpegPipeConfig,
    clip: &Path,
    inbox: &Receiver<Ask>,
    mut show: impl FnMut(Pixels) -> bool,
) -> Played {
    let options = PipeDecodeOptions {
        width: Some(LARGE_W),
        fps: Some(FPS),
        ..PipeDecodeOptions::default()
    };
    let Ok(mut frames) = FfmpegPipeDecoder::open(config, clip, &options) else {
        return Played::Out(0);
    };
    let mut shown = 0;
    while let Ok(Some(frame)) = frames.read_next_frame() {
        // A newer ask takes over at once.
        match inbox.try_recv() {
            Ok(ask) => return Played::Asked(ask),
            Err(TryRecvError::Disconnected) => return Played::Gone,
            Err(TryRecvError::Empty) => {}
        }
        if !show((frame.width, frame.height, frame.data)) {
            return Played::Gone;
        }
        shown += 1;
        match inbox.recv_timeout(Duration::from_secs_f64(1.0 / FPS)) {
            Ok(ask) => return Played::Asked(ask),
            Err(RecvTimeoutError::Disconnected) => return Played::Gone,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
    Played::Out(shown)
}

type Pixels = (u32, u32, Vec<u8>);

/// Pictures of a clip, `width` wide: one from the middle of each of `count` equal parts. Waits for
/// ffmpeg: never on the window's thread.
pub(crate) fn pictures(clip: &Path, width: u32, count: usize) -> Vec<Arc<RenderImage>> {
    let config = FfmpegPipeConfig::default();
    let place = |part: usize| (part as f64 + 0.5) / count as f64;
    (0..count)
        .filter_map(|part| {
            let (w, h, pixels) = picture(&config, clip, width, place(part))?;
            crate::shell::rgba_to_render_image(w, h, &pixels)
        })
        .collect()
}

/// The frame in the middle of a clip, where most openings have arrived.
fn middle(config: &FfmpegPipeConfig, clip: &Path, width: u32) -> Option<Pixels> {
    picture(config, clip, width, 0.5)
}

/// The frame `share` (0 to 1) into a clip.
fn picture(config: &FfmpegPipeConfig, clip: &Path, width: u32, share: f64) -> Option<Pixels> {
    if !clip.is_file() {
        return None;
    }
    let length = probe_media(config, clip).ok()?.duration_secs.unwrap_or(0.0);
    let options = PipeDecodeOptions {
        width: Some(width),
        start_secs: Some(length * share),
        max_frames: Some(1),
        ..PipeDecodeOptions::default()
    };
    let mut frames = FfmpegPipeDecoder::open(config, clip, &options).ok()?;
    let frame = frames.read_next_frame().ok()??;
    Some((frame.width, frame.height, frame.data))
}
