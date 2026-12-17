//! The spoken sentences of a document for the app's timeline voice lane, as the original reads
//! them (`backend/agent/service-live.mjs` voiceSentences): each visible voice's kept transcript
//! (the one beside its media file), its heard words placed in scene time, split into sentences
//! at . ? ! or ... (before closing quotes) or at a pause. Never transcribes: a voice without a
//! kept transcript has no sentences here.

use std::collections::HashSet;

use kino_audio_plan::speech::SpeechWord;
use kino_schema::{Document, LayerType};
use serde_json::Value;

use crate::AgentService;

/// A pause this long (seconds) between two words ends a sentence (`SENTENCE_GAP`).
const SENTENCE_GAP: f64 = 0.8;

/// One spoken sentence: its scene, the voice layer it comes from, when it is said (scene
/// seconds) and its words.
#[derive(Clone, Debug, PartialEq)]
pub struct SpokenSentence {
    pub scene_id: String,
    pub layer_id: String,
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// Every scene's spoken sentences, in scene order and then time order. `brief` is the project's
/// brief (the names a transcript was heard with).
pub fn spoken_sentences(
    svc: &AgentService,
    doc: &Document,
    brief: Option<&Value>,
) -> Vec<SpokenSentence> {
    let mut out = Vec::new();
    for scene in &doc.scenes {
        let mut done: HashSet<&str> = HashSet::new();
        let mut said = Vec::new();
        for layer in &scene.layers {
            if !matches!(layer.layer_type, LayerType::Audio | LayerType::Video)
                || layer.src.is_empty()
                || !layer.visible
                || done.contains(layer.id.as_str())
            {
                continue;
            }
            let pieces = kino_audio_plan::speech_pieces(scene, layer);
            done.extend(pieces.iter().map(|p| p.id.as_str()));
            let Some(&first) = pieces.first() else {
                continue;
            };
            let Ok(file) = crate::audio_measure::library_file_or_refuse(svc, first) else {
                continue;
            };
            let Some(transcript) = crate::transcripts::saved(&file, doc, brief, &first.src, false)
            else {
                continue;
            };
            let words: Vec<SpeechWord> = kino_audio_plan::speech_words(scene, &pieces, &transcript)
                .into_iter()
                .filter(|w| !w.unclear)
                .collect();
            for (start, end, text) in sentences(&words) {
                said.push(SpokenSentence {
                    scene_id: scene.id.clone(),
                    layer_id: first.id.clone(),
                    start,
                    end,
                    text,
                });
            }
        }
        said.sort_by(|a, b| a.start.total_cmp(&b.start));
        out.extend(said);
    }
    out
}

/// Words in time order grouped into sentences: `(start, end, text)`.
fn sentences(words: &[SpeechWord]) -> Vec<(f64, f64, String)> {
    let mut out = Vec::new();
    let mut open: Option<(f64, f64, Vec<&str>)> = None;
    for (index, word) in words.iter().enumerate() {
        let sentence = open.get_or_insert((word.start, word.end, Vec::new()));
        sentence.1 = word.end;
        sentence.2.push(word.text.trim());
        let next = words.get(index + 1);
        let pause = next.is_some_and(|n| n.start - word.end >= SENTENCE_GAP);
        if next.is_none() || ends_sentence(&word.text) || pause {
            let (start, end, parts) = open.take().unwrap_or_default();
            out.push((start, end, join_words(&parts)));
        }
    }
    out
}

/// A word that ends with . ? ! or an ellipsis, before any closing quotes or brackets.
fn ends_sentence(word: &str) -> bool {
    let bare = word.trim_end_matches(['"', '\u{201d}', '\'', ')', ']']);
    bare.ends_with(['.', '?', '!', '\u{2026}'])
}

/// The words joined by spaces, with no space before punctuation.
fn join_words(parts: &[&str]) -> String {
    let mut text = String::new();
    for part in parts.iter().filter(|p| !p.is_empty()) {
        let glued = part.starts_with([',', '.', '?', '!', '\u{2026}']);
        if !text.is_empty() && !glued {
            text.push(' ');
        }
        text.push_str(part);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str, start: f64, end: f64) -> SpeechWord {
        SpeechWord {
            index: 0,
            text: text.to_string(),
            start,
            end,
            cut: 0.0,
            p: 1.0,
            unclear: false,
            piece_id: None,
        }
    }

    #[test]
    fn words_split_into_sentences_at_stops_and_pauses() {
        let words = [
            word("Hello", 0.0, 0.4),
            word("there.", 0.5, 0.9),
            word("Short", 1.0, 1.3),
            word("pause", 1.4, 1.8),
            word("here", 3.0, 3.4),
            word("\"really?\"", 3.5, 3.9),
        ];
        let said = sentences(&words);
        let texts: Vec<&str> = said.iter().map(|s| s.2.as_str()).collect();
        assert_eq!(texts, ["Hello there.", "Short pause", "here \"really?\""]);
        assert_eq!((said[1].0, said[1].1), (1.0, 1.8));
    }
}
