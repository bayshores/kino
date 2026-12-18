//! The timeline's sound clips drawn from their files' waveform peaks (`<file>.peaks`), as the
//! original's timeline route read them (`audioPeaks.get` for each sound layer it shows). The shell
//! asks for one file at a time, in the background, only for the sound clips the open timeline
//! shows, nearest the playhead first, and only while the window is in front. Each answer is kept by
//! source (32 files, oldest out) and turned into each clip's loudness across its span.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use kino_audio::AudioPeaksSidecar;
use kino_schema::{Layer, LayerType, Scene};

/// The most files whose peaks are kept.
pub const KEPT_FILES: usize = 32;
/// Seconds of timeline one wave value covers, and the most values a clip gets.
const WAVE_STEP: f64 = 0.05;
const MAX_WAVE: usize = 2000;

/// Peaks kept by source. `None` marks a file without readable sound, so it is not asked again.
#[derive(Default)]
pub struct PeaksCache {
    files: VecDeque<(String, Option<Arc<AudioPeaksSidecar>>)>,
}

impl PeaksCache {
    /// Whether an answer for `src` is kept (with or without sound).
    pub fn has(&self, src: &str) -> bool {
        self.files.iter().any(|(kept, _)| kept == src)
    }

    pub fn peaks(&self, src: &str) -> Option<&AudioPeaksSidecar> {
        self.files
            .iter()
            .find(|(kept, _)| kept == src)
            .and_then(|(_, peaks)| peaks.as_deref())
    }

    /// Keeps the answer for `src`; the oldest goes past `KEPT_FILES`.
    pub fn put(&mut self, src: String, peaks: Option<Arc<AudioPeaksSidecar>>) {
        self.files.retain(|(kept, _)| *kept != src);
        self.files.push_back((src, peaks));
        while self.files.len() > KEPT_FILES {
            self.files.pop_front();
        }
    }
}

/// A clip's span on the timeline, as the timeline draws it (`timeline_layers_for_scene`).
fn span_of(layer: &Layer, scene_duration: f64) -> (f64, f64) {
    let scene_dur = scene_duration.max(0.1);
    let start = layer.media_start.max(0.0);
    let dur = if layer.media_duration > 0.0 {
        layer.media_duration
    } else {
        scene_dur
    };
    let end = (start + dur).clamp(start + 0.05, scene_dur.max(start + 0.05));
    (start, end)
}

/// Whether the timeline draws `layer` as a sound clip: a sound layer outside the voice lane.
fn drawn_as_sound(layer: &Layer, voice_ids: &[String]) -> bool {
    layer.layer_type == LayerType::Audio && !layer.src.is_empty() && !voice_ids.contains(&layer.id)
}

/// The sources of the sound clips crossing the window `(start, duration)`, nearest `playhead`
/// first, each source once.
pub fn shown_sources(
    scene: &Scene,
    voice_ids: &[String],
    playhead: f64,
    (view_start, view_dur): (f64, f64),
) -> Vec<String> {
    let view_end = view_start + view_dur;
    let mut shown: Vec<(f64, &str)> = scene
        .layers
        .iter()
        .filter(|layer| drawn_as_sound(layer, voice_ids))
        .filter_map(|layer| {
            let (start, end) = span_of(layer, scene.duration);
            let crosses = end > view_start && start < view_end;
            let distance = (start - playhead).max(playhead - end).max(0.0);
            crosses.then_some((distance, layer.src.as_str()))
        })
        .collect();
    shown.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut sources: Vec<String> = Vec::new();
    for (_, src) in shown {
        if !sources.iter().any(|seen| seen == src) {
            sources.push(src.to_string());
        }
    }
    sources
}

/// `layer`'s loudness (0 to 1) across its span on the timeline, evenly spaced, from its file's
/// peaks: each value is the loudest peak the clip plays in that stretch (speed and offset count).
pub fn wave_of(layer: &Layer, scene_duration: f64, peaks: &AudioPeaksSidecar) -> Vec<f32> {
    let (start, end) = span_of(layer, scene_duration);
    let count = (((end - start) / WAVE_STEP).ceil() as usize).clamp(1, MAX_WAVE);
    let each = peaks.seconds_per_peak.max(1e-6);
    let step = (end - start) / count as f64;
    let source = |t: f64| kino_anim::media_sound_time(layer, t) / each;
    (0..count)
        .map(|i| {
            let (a, b) = (
                source(start + i as f64 * step),
                source(start + (i + 1) as f64 * step),
            );
            let first = a.min(b).floor().max(0.0) as usize;
            let last = (a.max(b).ceil() as usize).max(first + 1);
            peaks
                .peaks
                .get(first..last.min(peaks.peaks.len()))
                .map_or(0.0, |part| part.iter().copied().fold(0.0, f32::max))
                .clamp(0.0, 1.0)
        })
        .collect()
}

/// Each drawn sound clip's wave in `scene`, for the files whose peaks are kept.
pub fn waves_for(
    scene: &Scene,
    voice_ids: &[String],
    cache: &PeaksCache,
) -> BTreeMap<String, Vec<f32>> {
    scene
        .layers
        .iter()
        .filter(|layer| drawn_as_sound(layer, voice_ids))
        .filter_map(|layer| {
            let peaks = cache.peaks(&layer.src)?;
            Some((layer.id.clone(), wave_of(layer, scene.duration, peaks)))
        })
        .collect()
}

/// The part of `wave` (a clip's whole span) the window shows, for a clip spanning `start..end`.
pub fn visible_part(wave: &[f32], start: f64, end: f64, view_start: f64, view_end: f64) -> &[f32] {
    let length = (end - start).max(1e-6);
    let at = |t: f64| (((t - start) / length).clamp(0.0, 1.0) * wave.len() as f64) as usize;
    let (first, last) = (at(view_start.max(start)), at(view_end.min(end)));
    wave.get(first..last.max(first + 1).min(wave.len()))
        .unwrap_or(wave)
}

/// The loudest value of `wave` under bar `index` of `count` bars.
pub fn bar_level(wave: &[f32], index: usize, count: usize) -> f32 {
    if wave.is_empty() || count == 0 {
        return 0.0;
    }
    let first = index * wave.len() / count;
    let last = ((index + 1) * wave.len() / count).max(first + 1);
    wave[first.min(wave.len() - 1)..last.min(wave.len())]
        .iter()
        .copied()
        .fold(0.0, f32::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sound(id: &str, src: &str, start: f64, duration: f64) -> Layer {
        let mut layer = kino_schema::create_layer(LayerType::Audio);
        layer.id = id.into();
        layer.src = src.into();
        layer.media_start = start;
        layer.media_duration = duration;
        layer
    }

    fn scene(layers: Vec<Layer>) -> Scene {
        let mut scene = kino_schema::create_scene_with_id("s1");
        scene.duration = 20.0;
        scene.layers = layers;
        scene
    }

    #[test]
    fn the_timeline_asks_for_shown_sound_clips_nearest_the_playhead_first() {
        let s = scene(vec![
            sound("far", "/api/media/far", 0.0, 2.0),
            sound("near", "/api/media/near", 9.0, 2.0),
            sound("vo", "/api/media/vo", 8.0, 4.0),
            sound("off", "/api/media/off", 18.0, 1.0),
            sound("again", "/api/media/near", 4.0, 1.0),
        ]);
        let voice = vec!["vo".to_string()];
        // The window shows 0 to 15 s: "off" is outside it and the voice is a lane of words.
        let asked = shown_sources(&s, &voice, 10.0, (0.0, 15.0));
        assert_eq!(asked, ["/api/media/near", "/api/media/far"]);
    }

    #[test]
    fn a_clip_wave_follows_its_file_peaks_from_its_offset() {
        // A 4 s file: quiet for 2 s, then loud.
        let peaks = AudioPeaksSidecar {
            version: kino_audio::AUDIO_PEAK_VERSION,
            available: true,
            reason: None,
            duration: 4.0,
            seconds_per_peak: 0.01,
            peaks: (0..400).map(|i| if i < 200 { 0.1 } else { 1.0 }).collect(),
        };
        let mut clip = sound("a", "/api/media/a", 1.0, 2.0);
        clip.media_offset = 1.0;
        let wave = wave_of(&clip, 20.0, &peaks);
        // 2 s of timeline at 0.05 s a value; the file's 1 to 3 s: quiet, then loud.
        assert_eq!(wave.len(), 40);
        assert!(wave[..19].iter().all(|&v| (v - 0.1).abs() < 1e-6));
        assert!(wave[21..].iter().all(|&v| v == 1.0));

        let mut cache = PeaksCache::default();
        cache.put("/api/media/a".into(), Some(Arc::new(peaks)));
        let waves = waves_for(&scene(vec![clip]), &[], &cache);
        assert_eq!(waves["a"], wave);
        // Zoomed in on the clip's second half, the loud part fills the bars.
        let half = visible_part(&wave, 1.0, 3.0, 2.0, 3.0);
        assert_eq!(half.len(), 20);
        assert_eq!(bar_level(half, 19, 20), 1.0);
    }
}
