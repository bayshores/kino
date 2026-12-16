//! The moves: designed set pieces that work on the scene's own layers.
//!
//! `fields` reads what each move is called and takes from `data/moves.json`, `runner` times a move,
//! `making` and `stage` put what it makes in the scene, `kit`, `ink`, `subject` and `text` are what
//! moves build with, and every other file holds the moves of one family.
pub mod backdrop;
pub mod breakup;
pub mod composite;
pub mod crop;
pub mod cuts;
pub mod energy;
pub mod fields;
pub mod hue_cycle;
pub mod ink;
pub mod kit;
pub mod lines;
mod making;
pub mod runner;
pub mod stage;
pub mod subject;
pub mod text;
pub mod transitions;

use fields::{SHEETS, Sheet};
use runner::{Behavior, MadeMove, MoveOptions};

/// A move's sheet by its name; a name it had before still finds it.
pub fn sheet_named(name: &str) -> Option<&'static Sheet> {
    let name = match name {
        "kicker-headline" => "headline-write",
        name => name,
    };
    SHEETS.iter().find(|sheet| sheet.name == name)
}

/// The code of a move.
pub fn behavior_of(name: &str) -> Option<Behavior> {
    Some(match name {
        "backdrop-flash" => backdrop::BACKDROP_FLASH,
        "picture-in-picture" => composite::PICTURE_IN_PICTURE,
        "split-screen" => composite::SPLIT_SCREEN,
        "draw-on" => lines::DRAW_ON,
        "smear" => breakup::SMEAR,
        "shatter" => breakup::SHATTER,
        "energy-aura" => energy::ENERGY_AURA,
        "zoom-blur" => cuts::ZOOM_BLUR,
        "flash" => cuts::FLASH_CUT,
        "light-leak" => cuts::LIGHT_LEAK,
        "slice" => cuts::SLICE,
        "glitch" => cuts::GLITCH,
        "blur-dissolve" => cuts::BLUR_DISSOLVE,
        "card-tilt" => cuts::CARD_TILT,
        "shape-wipe" => cuts::SHAPE_WIPE,
        "hue-cycle" => hue_cycle::HUE_CYCLE,
        "zoom-through" => transitions::ZOOM_THROUGH,
        "whip-pan" => transitions::WHIP_PAN,
        "mask-through-shape" => transitions::MASK_THROUGH_SHAPE,
        _ => return None,
    })
}

/// Builds a move by name, without changing the scene.
pub fn run_named(name: &str, options: &MoveOptions) -> Result<MadeMove, crate::BlocksError> {
    let unknown = || crate::BlocksError::UnknownMove(name.to_string());
    let sheet = sheet_named(name).ok_or_else(unknown)?;
    let behavior = behavior_of(&sheet.name).ok_or_else(unknown)?;
    runner::run_move(sheet, &behavior, options)
}
