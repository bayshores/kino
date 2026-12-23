//! The scene builder: turns a look, a brand and the agent's own words into layers.
//!
//! `style` picks fonts, sizes and colors, `build` makes and fits the layers, `runner` times a
//! recipe's parts, and `hold` and `backdrop` keep the picture alive behind and while it is read.
//! `compose` puts several recipes after each other, with `transitions` between them.
pub(crate) mod backdrop;
pub mod build;
pub mod compose;
pub(crate) mod hold;
pub mod moves;
pub mod recipes;
pub mod runner;
pub mod style;
pub mod transitions;
pub mod values;
pub mod video_formats;
