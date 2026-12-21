//! Domain-grouped rule evaluation modules covering all 146 non-pixel rules
//! (paired with the 13 pixel rules in `crate::pixels` for all 159 rules).

pub mod audio;
pub mod direction;
pub mod footage;
pub mod layout;
pub mod motion;
pub mod perception;
pub mod reference_voice;
pub mod style;
pub mod tells;
pub mod typography;
pub mod voice_bed;
