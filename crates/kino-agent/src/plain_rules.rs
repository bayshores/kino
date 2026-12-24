//! What each finding means to someone who does not know the rule: its name in plain words, why it
//! matters, and another way out when the first fix did not clear it.

pub struct Plain {
    pub title: &'static str,
    pub why: &'static str,
    pub other: &'static str,
}

const ANY: &str = "Try something of another kind: make it smaller, move it, or take it out.";

/// The rule in plain words. A rule with none of its own gets the general ones.
pub fn plain(rule: &str) -> Plain {
    let (title, why, other) = match rule {
        "contrast" => (
            "Text is hard to see",
            "Its color is too close to what is behind it.",
            "Put a plate behind the text, or move it off the busy part of the picture.",
        ),
        "overlap" | "text_collision" | "type_covered" => (
            "Things cover each other",
            "Text or a logo is under something else or runs into it.",
            "Place one next to the other: place {layers, below:<layer>, gap}.",
        ),
        "text_ghost" => (
            "Two texts show through each other",
            "One text is still fading out while the next is already there.",
            "End the first text before the second begins.",
        ),
        "cut_off_at_rest" | "perception_ocr_clipped" => (
            "Something is cut off",
            "Part of it sits outside the frame or its own box while it stands still.",
            "Make it smaller with fit, or give its box more room.",
        ),
        "perception_ocr_missing" => (
            "A text cannot be read in the picture",
            "The text is in the project, but it does not show in the finished frame.",
            "Look at the frame: it may be covered, see-through or the same color as its back.",
        ),
        "perception_blank_frame" => (
            "The picture is empty",
            "Nothing shows for a moment where something should.",
            "Fill the gap with the shot before or after it.",
        ),
        "perception_focal_occlusion" | "overlay_covers_subject" => (
            "Something covers the subject",
            "The person or thing the shot is about is hidden.",
            "Move the text to the empty side of the picture.",
        ),
        "placeholder_text" => (
            "Stand-in text is still there",
            "It reads like a blank that nobody filled in.",
            "Write the real words, or delete the layer.",
        ),
        "rejected_text" => (
            "Words you turned down are on screen",
            "The person already said no to them.",
            "Write something else.",
        ),
        "style_avoided" => (
            "A style you turned down is used",
            "The person asked for it to stay out of the video.",
            "Use another technique.",
        ),
        "flashing" => (
            "It flashes too fast",
            "Fast flashing can cause seizures.",
            "Hold each picture longer, or make the flash smaller and softer.",
        ),
        "luma_jump" => (
            "The brightness jumps",
            "A sudden change of light in one shot looks like a mistake.",
            "Spread the change over a longer time.",
        ),
        "frozen_picture" | "frozen_footage" | "frozen_screen" => (
            "The video stands still",
            "A clip stops moving while it is on screen.",
            "Use another part of the clip, or cut away sooner.",
        ),
        "damaged_clip" | "render_artifact" => (
            "A clip is damaged",
            "Its picture has broken blocks or wrong colors.",
            "Use another part of the clip, or import it again.",
        ),
        "script_layer_error" | "program_error" | "script_layer_empty" => (
            "A drawn layer does not work",
            "Its code failed, so its picture is missing.",
            "Go back to the version that drew, or replace the layer.",
        ),
        "assertions" => (
            "A promise about this scene is broken",
            "The scene says what must be true of it, and it no longer is.",
            "Restore what changed, or drop the promise if the plan changed.",
        ),
        "speech_cut" | "mid_vocal_chop" | "mute_word" => (
            "A voice is cut off",
            "It starts or stops in the middle of a word or a sentence.",
            "Move the cut to a pause between words.",
        ),
        "speech_unplayed" => (
            "A voice is never heard",
            "The words are there, but nothing plays them.",
            "Give the clip its sound back, or remove the line.",
        ),
        "out_of_sync" => (
            "Sound and picture do not match",
            "The voice is heard before or after the mouth moves.",
            "Play the sound from the same clip as the picture.",
        ),
        "song_join_defect" => (
            "The music jumps",
            "Two parts of the song do not join cleanly.",
            "Join them on the beat.",
        ),
        "screen_unreadable" => (
            "A screen recording is too small to read",
            "The words in it cannot be read at this size.",
            "Zoom in on the part that matters.",
        ),
        "type_min" => (
            "Text is small",
            "It is hard to read on a phone.",
            "Use fewer words so the text can be larger.",
        ),
        "reading_time" => (
            "Text goes by quickly",
            "There is not enough time to read it.",
            "Use fewer words, or keep it on screen longer.",
        ),
        "safe_zone" => (
            "Text is close to the edge",
            "A phone's buttons may cover it.",
            "Use a slot: place {layers, slot}.",
        ),
        "soft_upscale" => (
            "A picture is blurry",
            "It is drawn larger than its file.",
            "Show it smaller, or use a larger file.",
        ),
        "font_fallback" => (
            "Another font is used",
            "The font that was asked for is not on this Mac.",
            "Import the font, or pick one kino has.",
        ),
        "edge_linger" => (
            "Something hangs at the edge",
            "A thin part of it stays in view at the edge of the frame.",
            "Move it fully in or fully out.",
        ),
        "effect_fit" | "program_no_effect" => (
            "An effect does nothing here",
            "It has no reason in the picture, or it changes nothing you can see.",
            "Take the effect off.",
        ),
        "music_hard_stop" => (
            "The music stops suddenly",
            "It ends without a fade or a last note.",
            "End on the song's last beat, or fade it out.",
        ),
        "voice_under_bed" => (
            "The voice is too quiet",
            "The music is louder than the person who speaks.",
            "Lower the music while someone speaks.",
        ),
        "uncredited_synth_sfx" => (
            "A sound has no source",
            "Nobody can tell where it came from or who to credit.",
            "Use a sound from the library, or write down where it is from.",
        ),
        "head_cut_off" => (
            "A head is cut off",
            "The frame cuts through the person's face or hair.",
            "Move the crop up, or show more of the picture.",
        ),
        "linear_motion" => (
            "Motion looks mechanical",
            "It moves at one speed from start to end.",
            ANY,
        ),
        "lone_zoom" => (
            "A single zoom",
            "It zooms while everything else is still.",
            ANY,
        ),
        "repetitive_motion" => (
            "The same slow zoom again and again",
            "Shot after shot moves the same way.",
            ANY,
        ),
        "monotone_caption_layout" => (
            "Titles always in one spot",
            "Four or more in a row sit in the same place.",
            ANY,
        ),
        "void_text_monologue" => (
            "Only text on an empty background",
            "Three or more texts in a row with nothing else to see.",
            ANY,
        ),
        "fake_ui_mockup" => (
            "A made-up app window",
            "It is drawn from shapes and is not a real screen.",
            ANY,
        ),
        "spring_on_fade" => ("A fade bounces", "Fades look better without a bounce.", ANY),
        "reference" => ("Made without reference videos", "", ANY),
        _ => ("A style suggestion", "", ANY),
    };
    Plain { title, why, other }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_rule_that_can_stop_a_final_is_said_in_plain_words() {
        let general = plain("no_such_rule").title;
        let missing: Vec<&str> = kino_quality::RULES
            .iter()
            .filter(|rule| {
                let finding = kino_quality::Finding::new(rule.code, rule.severity, "");
                kino_quality::blocks_final(&finding, true)
            })
            .map(|rule| rule.code)
            .filter(|code| plain(code).title == general)
            .collect();
        assert!(missing.is_empty(), "{missing:?}");
    }
}
