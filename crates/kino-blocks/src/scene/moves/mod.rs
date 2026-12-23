//! The moves: designed set pieces that work on the scene's own layers.
//!
//! `fields` reads what each move is called and takes from `data/moves.json`, `runner` times a move,
//! `making` and `stage` put what it makes in the scene, `kit`, `ink`, `subject` and `text` are what
//! moves build with, and every other file holds the moves of one family.
pub(crate) mod accent;
pub(crate) mod backdrop;
pub(crate) mod breakup;
pub(crate) mod build_in;
pub(crate) mod camera;
pub(crate) mod carry;
pub(crate) mod composite;
pub(crate) mod crop;
pub(crate) mod cursor;
pub(crate) mod cuts;
pub(crate) mod energy;
pub mod fields;
pub(crate) mod footage;
pub(crate) mod freeze;
pub(crate) mod hue_cycle;
pub(crate) mod impact;
pub mod ink;
pub(crate) mod kit;
pub(crate) mod launch;
pub(crate) mod light;
pub(crate) mod lines;
mod making;
pub(crate) mod mosaic;
pub(crate) mod motives;
pub(crate) mod music_time;
pub(crate) mod plane;
pub(crate) mod product;
pub(crate) mod recording;
pub(crate) mod roll;
pub mod runner;
pub(crate) mod setpieces;
pub(crate) mod silhouette;
pub(crate) mod split;
pub mod stage;
pub(crate) mod stream;
pub(crate) mod subject;
pub mod subject_ink;
pub mod text;
pub(crate) mod transitions;
pub(crate) mod type_moves;
pub(crate) mod typing;
pub(crate) mod word_panel;

use fields::{OPTICAL_SHEETS, SHEETS, Sheet};
use runner::{Behavior, MadeMove, MoveOptions};

/// A move's sheet by its name; a name it had before still finds it.
pub fn sheet_named(name: &str) -> Option<&'static Sheet> {
    let name = match name {
        "kicker-headline" => "headline-write",
        name => name,
    };
    SHEETS
        .iter()
        .chain(OPTICAL_SHEETS.iter())
        .find(|sheet| sheet.name == name)
}

/// The code of a move.
pub fn behavior_of(name: &str) -> Option<Behavior> {
    Some(match name {
        "backdrop-flash" => backdrop::BACKDROP_FLASH,
        "shatter" => breakup::SHATTER,
        "smear" => breakup::SMEAR,
        "build-in" => build_in::BUILD_IN,
        "punch-in" => camera::PUNCH_IN,
        "shake" => camera::SHAKE,
        "picture-in-picture" => composite::PICTURE_IN_PICTURE,
        "split-screen" => composite::SPLIT_SCREEN,
        "cursor" => cursor::CURSOR,
        "blur-dissolve" => cuts::BLUR_DISSOLVE,
        "card-tilt" => cuts::CARD_TILT,
        "flash" => cuts::FLASH_CUT,
        "film-burn" => cuts::FILM_BURN,
        "glitch" => cuts::GLITCH,
        "light-leak" => cuts::LIGHT_LEAK,
        "shape-wipe" => cuts::SHAPE_WIPE,
        "subject-matte-wipe" => cuts::SUBJECT_MATTE_WIPE,
        "slice" => cuts::SLICE,
        "zoom-blur" => cuts::ZOOM_BLUR,
        "energy-aura" => energy::ENERGY_AURA,
        "hue-cycle" => hue_cycle::HUE_CYCLE,
        "impact-accent" => impact::IMPACT_ACCENT,
        "carry" => carry::CARRY,
        "ui-plane" => plane::UI_PLANE,
        "impact-silhouette" => silhouette::IMPACT_SILHOUETTE,
        "word-panel" => word_panel::WORD_PANEL,
        "freeze-shutter" => freeze::FREEZE_SHUTTER,
        "masked-type" => freeze::MASKED_TYPE,
        "perceive-insert" => footage::PERCEIVE_INSERT,
        "voice-type" => footage::VOICE_TYPE,
        "speed-ramp" => music_time::SPEED_RAMP,
        "velocity" => music_time::VELOCITY,
        "beat-repeat" => music_time::BEAT_REPEAT,
        "headline-write" => launch::HEADLINE_WRITE,
        "logo-settle" => launch::LOGO_SETTLE_MOVE,
        "count-up" => launch::COUNT_UP,
        "rgb-split-hit" => setpieces::RGB_SPLIT_HIT,
        "parallax-stack" => setpieces::PARALLAX_STACK,
        "logo-match-move" => setpieces::LOGO_MATCH_MOVE,
        "speed-lines-phone" => setpieces::SPEED_LINES_PHONE,
        "swipe-cards" => setpieces::SWIPE_CARDS,
        "tile-ring" => setpieces::TILE_RING,
        "caption-words" => type_moves::CAPTION_WORDS,
        "status-line" => type_moves::STATUS_LINE,
        "push-through-type" => type_moves::PUSH_THROUGH_TYPE,
        "screen-recording" => recording::SCREEN_RECORDING,
        "accent-hit" => accent::ACCENT_HIT,
        "light-sweep" => accent::LIGHT_SWEEP,
        "light-shape" => light::LIGHT_SHAPE,
        "overexpose" => light::OVEREXPOSE,
        "draw-on" => lines::DRAW_ON,
        "mosaic-reveal" => mosaic::MOSAIC_REVEAL,
        "card-into-device" => product::CARD_INTO_DEVICE,
        "lift-focus" => product::LIFT_FOCUS,
        "window-punch-in" => product::WINDOW_PUNCH_IN,
        "roll" => roll::ROLL,
        "split-fields" => split::SPLIT_FIELDS,
        "assemble" => stream::ASSEMBLE,
        "decode" => stream::DECODE,
        "rewrite" => stream::REWRITE,
        "stream" => stream::STREAM,
        "mask-through-shape" => transitions::MASK_THROUGH_SHAPE,
        "match-motion" => transitions::MATCH_MOTION,
        "whip-pan" => transitions::WHIP_PAN,
        "whip-spin" => transitions::WHIP_SPIN,
        "whip-zoom" => transitions::WHIP_ZOOM,
        "zoom-through" => transitions::ZOOM_THROUGH,
        "type-on" => typing::TYPE_ON,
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
