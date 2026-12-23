//! When the opening and closing words stand, and which shots a card of theirs hides.

use super::*;

const PANEL_IN: f64 = 0.45;
const PANEL_OUT: f64 = 0.35;
/// A scrim darkens a large part of the picture: a shorter fade reads as a flicker.
pub(super) const SCRIM_OUT: f64 = 0.4;

/// The opening or closing words of the cut, with the seconds they stand.
pub(super) struct Words<'a> {
    pub(super) text: &'a str,
    pub(super) treatment: TitleTreatment,
    pub(super) start_s: f64,
    pub(super) end_s: f64,
}

impl Words<'_> {
    /// A card over the whole frame: nothing under it is seen.
    fn hides_all(&self) -> bool {
        matches!(self.treatment, TitleTreatment::FullBleedCard { .. })
    }
}

/// A card or a split panel is cut to like a shot; other words come in over one.
pub(super) fn cut_to(treatment: TitleTreatment) -> bool {
    matches!(
        treatment,
        TitleTreatment::FullBleedCard { .. } | TitleTreatment::EditorialSplit { .. }
    )
}

fn asked(text: Option<&String>) -> Option<&str> {
    text.map(|t| t.trim()).filter(|t| !t.is_empty())
}

/// The title, on the first shots or cut to before them.
pub(super) fn opening_words<'a>(
    input: &'a DnaCompileInput,
    slots: &[RawSlot],
    duration_s: f64,
    fps: f64,
) -> Option<Words<'a>> {
    let text = asked(input.typography.title_text.as_ref())?;
    let letters = text.chars().count();
    let treatment = choose_title_treatment(&input.dna, true, letters);
    let hold = (letters as f64 / 20.0)
        .max(20.0 / fps)
        .max(f64::from(input.dna.typography.hold_median_s).clamp(1.2, 2.4));
    let start_s = if cut_to(treatment) {
        0.0
    } else {
        FIRST_WORDS_AT
    };
    let held = (start_s + hold + 0.55)
        .min(duration_s * 0.36)
        .max(start_s + hold + 0.30);
    // A card ends on a cut of the shots when one is near, and stays under 3 s.
    let end_s = if cut_to(treatment) {
        (slots.iter().map(|s| s.end_s))
            .find(|t| (1.35..=2.45).contains(t))
            .unwrap_or(held.min(2.25))
    } else {
        held
    };
    (end_s + 0.4 < duration_s).then_some(Words {
        text,
        treatment,
        start_s,
        end_s,
    })
}

/// The closing words, none before `free_from`.
pub(super) fn closing_words<'a>(
    input: &'a DnaCompileInput,
    slots: &[RawSlot],
    free_from: f64,
    duration_s: f64,
    fps: f64,
) -> Option<Words<'a>> {
    let text = asked(input.typography.end_text.as_ref())?;
    let letters = text.chars().count();
    let treatment = choose_title_treatment(&input.dna, false, letters);
    let hold = (letters as f64 / 20.0).max(20.0 / fps).max(1.3);
    let span = hold + 0.65;
    let end_s = if cut_to(treatment) {
        duration_s
    } else {
        (duration_s - 0.15).max(free_from + span)
    };
    let latest = (end_s - span).max(free_from);
    let start_s = if cut_to(treatment) {
        (slots.iter().rev().map(|s| s.start_s))
            .find(|&t| t >= free_from && (1.5..=2.8).contains(&(duration_s - t)))
            .unwrap_or(latest)
    } else {
        latest
    };
    (end_s <= duration_s + 0.01 && end_s - start_s >= hold + 0.2).then_some(Words {
        text,
        treatment,
        start_s,
        end_s,
    })
}

/// The shots without the parts a full card hides, so no footage plays where nobody sees it.
/// A spoken line keeps its shot: it is heard under the card.
pub(super) fn shots_in_sight(slots: Vec<RawSlot>, words: &[&Words]) -> Vec<RawSlot> {
    let seen: Vec<RawSlot> = (slots.iter())
        .filter_map(|slot| {
            let mut slot = slot.clone();
            for card in words
                .iter()
                .filter(|w| w.hides_all() && slot.line.is_none())
            {
                if slot.start_s < card.start_s && card.start_s - slot.start_s >= MIN_SHOT_SECONDS {
                    slot.end_s = slot.end_s.min(card.start_s);
                } else if slot.end_s - card.end_s >= MIN_SHOT_SECONDS {
                    slot.start_s = slot.start_s.max(card.end_s);
                } else if slot.start_s >= card.start_s - 1e-6 && slot.end_s <= card.end_s + 1e-6 {
                    return None;
                }
            }
            Some(slot)
        })
        .collect();
    if seen.is_empty() { slots } else { seen }
}

/// How a split panel comes and goes: it slides over the running shot, as nothing cuts there. One
/// that opens the film already stands.
pub(super) fn panel_slides(
    id: &str,
    (start_s, end_s): (f64, f64),
    holds: bool,
    (off_x, x): (f64, f64),
) -> Vec<Value> {
    let mut anims = vec![json!({
        "id": format!("{id}.show"),
        "name": "Show",
        "kind": "show",
        "start": round3(start_s),
    })];
    let away = json!({ "x": round2(off_x) });
    let home = json!({ "x": round2(x) });
    if start_s > 0.0 {
        let ease = OPT_EASE_OUT;
        let (from, to) = (away.clone(), home.clone());
        let name = format!("{id}.in");
        push_tween_anim(
            &mut anims, &name, "Slide in", "in", start_s, PANEL_IN, ease, from, to,
        );
    }
    if !holds {
        let (name, at) = (format!("{id}.out"), end_s - PANEL_OUT);
        push_tween_anim(
            &mut anims,
            &name,
            "Slide out",
            "out",
            at,
            PANEL_OUT,
            OPT_ACCEL,
            home,
            away,
        );
        anims.push(json!({
            "id": format!("{id}.hide"),
            "name": "Hide",
            "kind": "hide",
            "start": round3(end_s),
        }));
    }
    anims
}
