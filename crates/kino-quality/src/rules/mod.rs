//! Domain-grouped rule evaluation modules covering the 150 data rules
//! (paired with the 17 pixel rules, most in `crate::pixels`, and the 3 of the deep check for
//! all 170 rules).

pub mod audio;
pub mod direction;
pub mod footage;
pub mod glyphs;
pub mod layout;
pub mod motion;
pub mod perception;
pub mod reference_voice;
pub mod sound_craft;
pub mod style;
pub mod tells;
pub mod typography;
pub mod voice_bed;
