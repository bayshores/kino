//! Bespoke custom SVG editorial display wordmarks for the crafting stage centerpiece.
//!
//! Each phrase is baked as pure `<path>` vector artwork combining tight geometric sans
//! (`Plus Jakarta Sans ExtraBold`) with contrasting editorial serif italic
//! (`Noto Serif Bold Italic`), subtle film-gate registration ticks, and dual-tone ink
//! rasterized at 2x Retina through `usvg` + `resvg` into a bounded thread-local LRU cache.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Arc;

use gpui::RenderImage;
use image::{Frame, RgbaImage};
use smallvec::smallvec;
use tiny_skia::{Pixmap, Transform};

/// Render scale factor for crisp Retina output on macOS displays.
const WORDMARK_SCALE: f32 = 2.0;
/// Maximum cached wordmark textures in memory.
const MAX_WORDMARK_CACHE: usize = 24;

/// High-level creative mood of the active agent turn, used to pick an appropriate studio phrase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum WordmarkMood {
    Cooking,
    Editing,
    Sound,
    Polishing,
}

/// Curated bespoke SVG display wordmarks shown in the center of the crafting stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum StageWordmark {
    KinoCooking,
    FindingRhythm,
    StudyingCraft,
    GatheringPieces,
    CuttingEdit,
    ShapingStory,
    BuildingCut,
    LockingBeat,
    TuningMix,
    CheckingFrame,
    PolishingCut,
}

impl StageWordmark {
    /// Stable identifier used for cross-fade keys and caching.
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::KinoCooking => "kino_cooking",
            Self::FindingRhythm => "finding_rhythm",
            Self::StudyingCraft => "studying_craft",
            Self::GatheringPieces => "gathering_pieces",
            Self::CuttingEdit => "cutting_edit",
            Self::ShapingStory => "shaping_story",
            Self::BuildingCut => "building_cut",
            Self::LockingBeat => "locking_beat",
            Self::TuningMix => "tuning_mix",
            Self::CheckingFrame => "checking_frame",
            Self::PolishingCut => "polishing_cut",
        }
    }

    /// Plain accessible text describing this SVG wordmark.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::KinoCooking => "kino is cooking",
            Self::FindingRhythm => "finding the rhythm",
            Self::StudyingCraft => "studying the craft",
            Self::GatheringPieces => "gathering the pieces",
            Self::CuttingEdit => "cutting the edit",
            Self::ShapingStory => "shaping the story",
            Self::BuildingCut => "building the cut",
            Self::LockingBeat => "locking to the beat",
            Self::TuningMix => "tuning the mix",
            Self::CheckingFrame => "checking every frame",
            Self::PolishingCut => "polishing the cut",
        }
    }

    /// Raw embedded SVG template with theme color placeholders.
    fn template_svg(self) -> &'static str {
        match self {
            Self::KinoCooking => include_str!("../assets/stage-wordmarks/kino_cooking.svg"),
            Self::FindingRhythm => include_str!("../assets/stage-wordmarks/finding_rhythm.svg"),
            Self::StudyingCraft => include_str!("../assets/stage-wordmarks/studying_craft.svg"),
            Self::GatheringPieces => include_str!("../assets/stage-wordmarks/gathering_pieces.svg"),
            Self::CuttingEdit => include_str!("../assets/stage-wordmarks/cutting_edit.svg"),
            Self::ShapingStory => include_str!("../assets/stage-wordmarks/shaping_story.svg"),
            Self::BuildingCut => include_str!("../assets/stage-wordmarks/building_cut.svg"),
            Self::LockingBeat => include_str!("../assets/stage-wordmarks/locking_beat.svg"),
            Self::TuningMix => include_str!("../assets/stage-wordmarks/tuning_mix.svg"),
            Self::CheckingFrame => include_str!("../assets/stage-wordmarks/checking_frame.svg"),
            Self::PolishingCut => include_str!("../assets/stage-wordmarks/polishing_cut.svg"),
        }
    }

    /// Picks a varied phrase for `(mood, seed)` so each project has its own personality rather
    /// than repeating the exact same phrase every time.
    pub(crate) fn pick(mood: WordmarkMood, seed: u64) -> Self {
        let pool: &[Self] = match mood {
            WordmarkMood::Cooking => &[
                Self::KinoCooking,
                Self::FindingRhythm,
                Self::StudyingCraft,
                Self::GatheringPieces,
            ],
            WordmarkMood::Editing => &[Self::CuttingEdit, Self::ShapingStory, Self::BuildingCut],
            WordmarkMood::Sound => &[Self::LockingBeat, Self::TuningMix],
            WordmarkMood::Polishing => &[Self::CheckingFrame, Self::PolishingCut],
        };
        pool[(seed as usize) % pool.len()]
    }
}

/// Deterministic FNV-1a hash used to vary the wordmark phrase per project ID.
pub(crate) fn project_seed(project_id: &str, title: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let src = if project_id.trim().is_empty() {
        title
    } else {
        project_id
    };
    for b in src.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Cached 2x Retina rasterized custom SVG wordmark ready to place on the stage.
#[derive(Clone)]
pub(crate) struct WordmarkCard {
    pub image: Arc<RenderImage>,
    pub width: f32,
    pub height: f32,
}

struct CachedWordmark {
    key: String,
    card: WordmarkCard,
}

thread_local! {
    static WORDMARK_CACHE: RefCell<VecDeque<CachedWordmark>> =
        const { RefCell::new(VecDeque::new()) };
}

fn themed_svg(wordmark: StageWordmark, dark: bool) -> String {
    let raw = wordmark.template_svg();
    if dark {
        raw.replace("{LEAD_TOP}", "#f7f8fb")
            .replace("{LEAD_BOT}", "#c8d0de")
            .replace("{HERO_TOP}", "#fff4e2")
            .replace("{HERO_BOT}", "#e8c49a")
            .replace("{RIM}", "rgba(255,255,255,0.28)")
            .replace("{HERO_RIM}", "rgba(255,232,198,0.34)")
            .replace("{TICK}", "#b8c3d6")
            .replace("{SHADOW}", "#000000")
            .replace("{SHADOW_OP}", "0.52")
    } else {
        raw.replace("{LEAD_TOP}", "#121722")
            .replace("{LEAD_BOT}", "#2c3547")
            .replace("{HERO_TOP}", "#1d2432")
            .replace("{HERO_BOT}", "#5b4129")
            .replace("{RIM}", "rgba(18,23,34,0.12)")
            .replace("{HERO_RIM}", "rgba(91,65,41,0.16)")
            .replace("{TICK}", "#4a5466")
            .replace("{SHADOW}", "#12161f")
            .replace("{SHADOW_OP}", "0.10")
    }
}

fn pixmap_to_render_image(pixmap: &Pixmap) -> Option<Arc<RenderImage>> {
    let w = pixmap.width();
    let h = pixmap.height();
    let src = pixmap.data();
    let mut bgra = vec![0u8; src.len()];
    for (s, d) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(bgra.as_chunks_mut::<4>().0)
    {
        let a = s[3];
        if a == 0 {
            d.fill(0);
        } else if a == 255 {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = 255;
        } else {
            let a_u16 = u16::from(a);
            let r = ((u16::from(s[0]) * 255 + a_u16 / 2) / a_u16).min(255) as u8;
            let g = ((u16::from(s[1]) * 255 + a_u16 / 2) / a_u16).min(255) as u8;
            let b = ((u16::from(s[2]) * 255 + a_u16 / 2) / a_u16).min(255) as u8;
            d[0] = b;
            d[1] = g;
            d[2] = r;
            d[3] = a;
        }
    }
    let buf = RgbaImage::from_raw(w, h, bgra)?;
    Some(Arc::new(RenderImage::new(smallvec![Frame::new(buf)])))
}

/// Renders (or retrieves from cache) the bespoke SVG wordmark scaled cleanly to fit `max_w`.
pub(crate) fn render_wordmark(
    wordmark: StageWordmark,
    max_w: f32,
    dark: bool,
) -> Option<WordmarkCard> {
    // Bucket width to 16px steps so live window resize does not thrash the cache.
    let bucket_w = ((max_w.clamp(180.0, 560.0) / 16.0).round() * 16.0) as i32;
    let cache_key = format!("wm:{}:{}:{bucket_w}", wordmark.key(), u8::from(dark));
    if let Some(hit) = WORDMARK_CACHE.with(|cache| {
        cache
            .borrow()
            .iter()
            .find(|c| c.key == cache_key)
            .map(|c| c.card.clone())
    }) {
        return Some(hit);
    }

    let svg = themed_svg(wordmark, dark);
    let tree = usvg::Tree::from_str(&svg, &usvg::Options::default()).ok()?;
    let natural = tree.size();
    let nw = natural.width().max(1.0);
    let nh = natural.height().max(1.0);

    // Keep wordmark balanced and never over-enlarged on huge screens.
    let target_w = nw.min(bucket_w as f32).max(160.0);
    let scale_logical = target_w / nw;
    let logical_w = (nw * scale_logical).round().max(16.0);
    let logical_h = (nh * scale_logical).round().max(16.0);

    let px_w = (logical_w * WORDMARK_SCALE).round().max(1.0) as u32;
    let px_h = (logical_h * WORDMARK_SCALE).round().max(1.0) as u32;
    let mut pix = Pixmap::new(px_w, px_h)?;
    let sx = px_w as f32 / nw;
    let sy = px_h as f32 / nh;
    resvg::render(&tree, Transform::from_scale(sx, sy), &mut pix.as_mut());
    let image = pixmap_to_render_image(&pix)?;

    let card = WordmarkCard {
        image,
        width: logical_w,
        height: logical_h,
    };
    WORDMARK_CACHE.with(|cache| {
        let mut q = cache.borrow_mut();
        q.retain(|c| c.key != cache_key);
        q.push_back(CachedWordmark {
            key: cache_key,
            card: card.clone(),
        });
        while q.len() > MAX_WORDMARK_CACHE {
            q.pop_front();
        }
    });
    Some(card)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_custom_svg_wordmark_rasterizes_cleanly_in_dark_and_light() {
        let all = [
            StageWordmark::KinoCooking,
            StageWordmark::FindingRhythm,
            StageWordmark::StudyingCraft,
            StageWordmark::GatheringPieces,
            StageWordmark::CuttingEdit,
            StageWordmark::ShapingStory,
            StageWordmark::BuildingCut,
            StageWordmark::LockingBeat,
            StageWordmark::TuningMix,
            StageWordmark::CheckingFrame,
            StageWordmark::PolishingCut,
        ];
        for wm in all {
            for dark in [true, false] {
                let card = render_wordmark(wm, 460.0, dark)
                    .unwrap_or_else(|| panic!("wordmark {} failed to rasterize", wm.key()));
                assert!(card.width >= 160.0 && card.width <= 464.0);
                assert!(card.height >= 30.0 && card.height <= 120.0);
            }
        }
    }

    #[test]
    fn different_project_ids_vary_phrases_across_moods() {
        let mut seen = std::collections::HashSet::new();
        for idx in 0..24 {
            let seed = project_seed(&format!("proj-{idx}"), "demo");
            seen.insert(StageWordmark::pick(WordmarkMood::Cooking, seed));
        }
        assert_eq!(seen.len(), 4);
    }
}
