//! Counts made of texts: "11 pm", "12 am", "1 am", one after another in the same place, as layers
//! of their own or as one text that changes. The eye reads the words once and then watches the
//! number run, so only the last number has to stay long enough to read.

use kino_schema::LayerType;
use std::collections::HashSet;

use crate::check_view::{CheckView, ViewItem, box_at};

/// This many numbers in a row make a count.
const COUNT_STEPS: usize = 3;
/// The next number comes on within this long of the one before it (s).
const COUNT_GAP: f64 = 0.12;
/// And no number but the last stays longer (s): slower ones are titles to read.
const COUNT_STEP: f64 = 1.0;

/// The words around a text's number, with every digit run as `#`. A clock's halves count as one.
/// `None` without a number.
fn around_number(text: &str) -> Option<String> {
    let mut out = String::new();
    for ch in text.trim().to_lowercase().chars() {
        if !ch.is_ascii_digit() {
            out.push(ch);
        } else if !out.ends_with('#') {
            out.push('#');
        }
    }
    let same = |word: &str| match word.replace('.', "").as_str() {
        "am" | "pm" => "am".to_string(),
        "#am" | "#pm" => "# am".to_string(),
        "#:#am" | "#:#pm" => "#:# am".to_string(),
        _ => word.to_string(),
    };
    out.contains('#').then(|| {
        out.split_whitespace()
            .map(same)
            .collect::<Vec<_>>()
            .join(" ")
    })
}

struct Step<'a> {
    item: &'a ViewItem,
    from: f64,
    to: f64,
    first: usize,
    words: String,
}

/// The steps of the scene's counts but the last of each: whole layers by ID, and the numbers of
/// one changing text by ID and place in its `texts`.
#[derive(Debug, Default)]
pub(crate) struct Counts {
    layers: HashSet<String>,
    texts: HashSet<(String, i16)>,
}

impl Counts {
    /// Whether this text (`index` in a text that changes) is a number a count runs past.
    pub fn runs_past(&self, item: &ViewItem, index: Option<i16>) -> bool {
        self.layers.contains(&item.id)
            || index.is_some_and(|at| self.texts.contains(&(item.id.clone(), at)))
    }

    pub fn of(view: &CheckView) -> Self {
        let mut counts = Self::default();
        let mut steps: Vec<Step<'_>> = Vec::new();
        for item in view
            .items
            .iter()
            .filter(|item| item.kind == LayerType::Text)
        {
            if let Some(texts) = item.texts.as_ref().filter(|texts| texts.len() > 1) {
                let words: Vec<_> = texts.iter().map(|text| around_number(text)).collect();
                let mut first = 0;
                for run in words.chunk_by(|a, b| a.is_some() && a == b) {
                    if run.len() >= COUNT_STEPS {
                        let passed = first..first + run.len() - 1;
                        let places = passed.map(|at| (item.id.clone(), at as i16));
                        counts.texts.extend(places);
                    }
                    first += run.len();
                }
                continue;
            }
            let Some(words) = item.text.as_deref().and_then(around_number) else {
                continue;
            };
            let shown = |&at: &usize| item.samples.opacity[at] > 0.3;
            let Some(first) = (0..view.times.len()).find(shown) else {
                continue;
            };
            let last = (first..view.times.len()).rfind(shown).unwrap_or(first);
            steps.push(Step {
                item,
                from: view.times[first],
                to: view.times[last],
                first,
                words,
            });
        }
        steps.sort_by(|a, b| a.from.total_cmp(&b.from));
        let follows = |a: &Step<'_>, b: &Step<'_>| {
            let (was, now) = (box_at(a.item, a.first), box_at(b.item, b.first));
            let (wide, tall) = (was.width().min(now.width()), was.height().min(now.height()));
            let over = |a0: f64, a1: f64, b0: f64, b1: f64| a1.min(b1) - a0.max(b0);
            a.words == b.words
                && a.to - a.from < COUNT_STEP
                && (b.from - a.to).abs() <= COUNT_GAP
                && over(was.x0, was.x1, now.x0, now.x1) >= 0.5 * wide
                && over(was.y0, was.y1, now.y0, now.y1) >= 0.5 * tall
        };
        let mut taken: HashSet<usize> = HashSet::new();
        for start in 0..steps.len() {
            if taken.contains(&start) {
                continue;
            }
            let mut chain = vec![start];
            for next in start + 1..steps.len() {
                if !taken.contains(&next) && follows(&steps[chain[chain.len() - 1]], &steps[next]) {
                    chain.push(next);
                }
            }
            if chain.len() >= COUNT_STEPS {
                taken.extend(&chain);
                let passed = &chain[..chain.len() - 1];
                counts
                    .layers
                    .extend(passed.iter().map(|&at| steps[at].item.id.clone()));
            }
        }
        counts
    }
}
