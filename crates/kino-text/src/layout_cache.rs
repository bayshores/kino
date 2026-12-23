//! Laid out text, kept with the fonts it was made from.
//!
//! A layout reads the glyph outlines out of the font again, which is most of what one frame of a
//! text layer costs. The text rarely changes from frame to frame, so a registry keeps the last ones.

use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex, PoisonError};

use lru::LruCache;

use crate::layout::layout_fresh;
use crate::registry::FontRegistry;
use crate::{ShapedText, TextError, TextLayoutInput, TextResize};

/// Layouts kept per set of fonts, and the most glyphs they hold together (a few KB each).
const MAX_LAYOUTS: NonZeroUsize = NonZeroUsize::new(256).unwrap();
const MAX_GLYPHS: usize = 8_000;

type Kept = LruCache<String, (TextLayoutInput, Arc<ShapedText>)>;

/// The newest layouts of one set of fonts, keyed by everything a layout reads besides the fonts.
/// A registry whose fonts change starts another cache, and a copy of a registry shares this one.
#[derive(Default)]
pub(crate) struct LayoutCache(Mutex<Store>);

struct Store {
    kept: Kept,
    glyphs: usize,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            kept: LruCache::new(MAX_LAYOUTS),
            glyphs: 0,
        }
    }
}

fn glyphs(shaped: &ShapedText) -> usize {
    shaped.lines.iter().map(|l| l.glyphs.len()).sum()
}

impl LayoutCache {
    /// The kept layout of `input`, or a new one. Box sides that the text's own size replaces do
    /// not count as a difference.
    pub(crate) fn get(
        &self,
        input: &TextLayoutInput,
        fonts: &FontRegistry,
    ) -> Result<Arc<ShapedText>, TextError> {
        let mut asked = input.clone();
        match asked.text_resize {
            TextResize::WidthHeight => (asked.width, asked.height) = (0.0, 0.0),
            TextResize::Height => asked.height = 0.0,
            TextResize::Fixed => {}
        }
        let Ok(key) = serde_json::to_string(&asked) else {
            return layout_fresh(input, fonts).map(Arc::new);
        };
        let lock = || self.0.lock().unwrap_or_else(PoisonError::into_inner);
        // JSON writes every number that is not finite the same way, so the input is compared too.
        if let Some((from, found)) = lock().kept.get(&key)
            && *from == asked
        {
            return Ok(found.clone());
        }
        let shaped = Arc::new(layout_fresh(input, fonts)?);
        let count = glyphs(&shaped);
        if count <= MAX_GLYPHS {
            let mut store = lock();
            store.glyphs += count;
            if let Some((_, (_, old))) = store.kept.push(key, (asked, shaped.clone())) {
                store.glyphs -= glyphs(&old);
            }
            while store.glyphs > MAX_GLYPHS {
                let Some((_, (_, old))) = store.kept.pop_lru() else {
                    break;
                };
                store.glyphs -= glyphs(&old);
            }
        }
        Ok(shaped)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.0.lock().unwrap().kept.len()
    }
}
