//! What a saved reference is for: the part of the film its take names ("pacing: short cuts, then a
//! long hold"), or the person's own sentence about it in the ask. Checks, versus and the loudness
//! target compare that part only.

use kino_quality::{ReferenceFingerprint, ReferenceSpec};
use kino_schema::{Document, LayerType};
use kino_store::AgentState;

/// The parts of a film a reference is compared on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Purpose {
    pub structure: bool,
    pub pacing: bool,
    /// Type and lettering.
    pub words: bool,
    pub color: bool,
    pub sound: bool,
}

impl Purpose {
    pub(crate) const ALL: Self = Self {
        structure: true,
        pacing: true,
        words: true,
        color: true,
        sound: true,
    };

    /// The parts `text` names: before its colon for a take, anywhere in a sentence. With none
    /// named, every part, but its light only for a film with footage: a drawn film sets its own.
    pub(crate) fn of(text: &str, footage: bool) -> Self {
        let head = text.split_once(':').map_or(text, |(head, _)| head);
        let head = head.to_ascii_lowercase();
        let says = |known: &[&str]| {
            head.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|word| known.contains(&word))
        };
        let named = Self {
            structure: says(&["structure", "story", "transitions", "transition"]),
            pacing: says(&["pacing", "pace", "rhythm", "cutting", "motion", "camera"]),
            words: says(&["type", "typography", "lettering", "titles", "text"]),
            color: says(&["color", "colors", "palette", "light", "grade", "look"]),
            sound: says(&["sound", "sounds", "music", "mix", "audio", "loudness"]),
        };
        let none = Self {
            structure: false,
            pacing: false,
            words: false,
            color: false,
            sound: false,
        };
        if named != none {
            return named;
        }
        Self {
            color: footage,
            ..Self::ALL
        }
    }

    /// What the saved reference `id` is for: the person's sentence that names it first, then its
    /// take.
    pub(crate) fn saved(state: &AgentState, id: &str, footage: bool) -> Self {
        let every = Self::of("", footage);
        let bare = id.strip_prefix("yt:").unwrap_or(id);
        let asks = (state.brief.as_ref())
            .and_then(|brief| brief["fields"]["ask"].as_array().cloned())
            .unwrap_or_default();
        let theirs = (asks.iter().filter_map(|ask| ask["text"].as_str()))
            .flat_map(|ask| ask.split(['\n', ';']).flat_map(|line| line.split(". ")))
            .filter(|sentence| bare.len() >= 6 && sentence.contains(bare))
            .map(|sentence| Self::of(&sentence.replace(':', " "), footage))
            .find(|purpose| *purpose != every);
        theirs.unwrap_or_else(|| {
            let saved = crate::references::saved_refs(state);
            // Without a colon the take is only a remark.
            let take = saved.takes.get(id).filter(|take| take.contains(':'));
            take.map_or(every, |take| Self::of(take, footage))
        })
    }

    /// Whether its cuts and shots are compared.
    pub(crate) fn cutting(self) -> bool {
        self.structure || self.pacing
    }

    /// A reference's measures of these parts, without the others.
    pub(crate) fn only(self, spec: ReferenceSpec) -> ReferenceSpec {
        let fingerprint = spec.fingerprint.map(|print| {
            let light = ReferenceFingerprint::default();
            let mut kept = print.clone();
            if !self.color {
                kept.brightness = light.brightness;
                kept.dark_share = None;
                kept.contrast = None;
            }
            if !self.words {
                kept.text_entrances_per_10s = None;
                kept.text_on_plain = None;
                kept.text_share = None;
                kept.big_share = None;
                kept.entrances = None;
                kept.only_share = None;
            }
            if !self.cutting() {
                kept.still_share = None;
                kept.longest_still = None;
                kept.camera_moving = None;
                kept.cuts_in_motion = None;
            }
            kept
        });
        ReferenceSpec {
            fingerprint: fingerprint.filter(|print| *print != ReferenceFingerprint::default()),
            heard: spec.heard.filter(|_| self.sound || self.structure),
            heard_pending: spec.heard_pending && (self.sound || self.structure),
            ..spec
        }
    }
}

/// Whether a video or a picture is on screen, or read by a program.
pub(crate) fn has_footage(doc: &Document) -> bool {
    (doc.scenes.iter().filter(|scene| !scene.is_component))
        .flat_map(|scene| &scene.layers)
        .any(|layer| matches!(layer.layer_type, LayerType::Video | LayerType::Image))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_reference_is_compared_on_what_it_was_saved_for() {
        let mut state = AgentState::default();
        let refs = json!({ "saved": ["yt:sample00008", "yt:sample00010", "yt:sample00009"],
            "takes": { "yt:sample00008": "pacing: one thing at a time",
                "yt:sample00010": "pacing: a long hold" } });
        state.extra.insert("references".into(), refs);
        let spec = ReferenceSpec {
            fingerprint: Some(ReferenceFingerprint {
                brightness: Some(0.5),
                text_share: Some(0.4),
                still_share: Some(0.3),
                ..Default::default()
            }),
            ..Default::default()
        };
        let kept = |state: &AgentState, id: &str, footage| {
            let print = Purpose::saved(state, id, footage).only(spec.clone());
            let print = print.fingerprint.expect("measures left");
            (print.brightness, print.text_share, print.still_share)
        };
        assert_eq!(
            kept(&state, "yt:sample00008", true),
            (None, None, Some(0.3))
        );
        assert!(!Purpose::saved(&state, "yt:sample00008", true).sound);
        // Nothing says what the third is for: its light counts for a film with footage only.
        let all = (Some(0.5), Some(0.4), Some(0.3));
        assert_eq!(kept(&state, "yt:sample00009", true), all);
        assert_eq!(kept(&state, "yt:sample00009", false).0, None);
        // The person's own words come before the take.
        let ask = "Make a night film. Use youtu.be/sample00010 for the color. No logo.";
        state.brief = Some(json!({ "fields": { "ask": [{ "text": ask }] } }));
        assert_eq!(
            kept(&state, "yt:sample00010", false),
            (Some(0.5), None, None)
        );
    }
}
