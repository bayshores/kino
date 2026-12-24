//! GPU programs: small WGSL sources an agent writes, that draw on a layer's own pixels.
//!
//! A program is one text. Its functions decide what it is:
//! `paint(uv)` colors pixels, `step(uv)` carries a state from frame to frame, `scatter(dot)` breaks
//! the layer into dots, `fly(dot)` lets them remember how they move, `bend(uv)` folds it as a 3D surface. Lines that start with `//!` declare
//! its settings. This crate reads, checks and assembles that text; `kino-render-gpu` runs it.

mod assemble;
pub mod grow;
mod guard;
mod header;
mod identity;
mod light;
mod own;
mod pieces;
mod still;
mod times;

pub use assemble::{MAX_LOOP_WORK, Program, binding, compile};
pub use grow::{Form, Grown, Wish, breed, grow, mutate};
pub use header::{Bumps, Edge, Header, Input, Param, ParamKind, Units, read_color, read_header};
pub use identity::{code_id, shape_id};
pub use light::Light;
pub use pieces::{MAX_CARRIED, carried, inlined, own_code, uses, with_pieces};
pub use still::{DISSOLVE, still_code};
pub use times::{LEAVING, MAX_KEPT, Ring, TIME_SOURCES, Times};

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

/// The longest text of one program, not counting the pieces it uses (`MAX_CARRIED`).
pub const MAX_CODE: usize = 24_000;
/// How many settings one program declares.
pub const MAX_PARAMS: usize = 32;
/// How many other layers one program reads.
pub const MAX_INPUTS: usize = kino_schema::limits::MAX_PROGRAM_INPUTS;
/// How many lists of numbers (`//! data`) one program reads.
pub const MAX_DATA: usize = 4;
/// How many 3D objects (`//! model`) one program reads.
pub const MAX_MODELS: usize = kino_schema::limits::MAX_PROGRAM_MODELS;
/// The effect inputs that hold a transition's shots: `from_shot` (`from_shot_2`, ...) are the layers
/// that leave, `to_shot_2`, ... the ones that arrive beside the layer the effect is on.
pub const FROM_SHOT: &str = "from_shot";
pub const TO_SHOT: &str = "to_shot";
/// How many earlier frames `before()` reaches, and later ones `after()`.
pub const MAX_HISTORY: u32 = 48;
/// How many dots one program scatters.
pub const MAX_DOTS: u32 = 1_000_000;
/// How many letters, words or lines one program draws, counting every copy.
pub const MAX_LETTERS: u32 = 65_536;
/// How many dots `fly` moves: each remembers 128 bytes, kept twice and once more for each second.
pub const MAX_FLYING: u32 = 200_000;
/// How many dots `fly` moves when they look at each other (`crowd`, `//! solid`).
pub const MAX_CROWD: u32 = 60_000;
/// How many letters, words or lines `//! solid` keeps apart: each one is up to 24 circles.
pub const MAX_SOLID_LETTERS: u32 = 2_000;

/// Why a program was refused, in words an agent can act on.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ProgramError {
    /// The line of the program the problem is on (1 is the first), when one is known.
    pub line: Option<u32>,
    pub message: String,
}

impl ProgramError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            line: None,
            message: message.into(),
        }
    }

    pub(crate) fn at(line: u32, message: impl Into<String>) -> Self {
        Self {
            line: Some(line),
            message: format!("line {line}: {}", message.into()),
        }
    }
}

/// Whether an effect input holds a layer of a transition's shots.
pub fn is_shot_input(name: &str) -> bool {
    name.starts_with(FROM_SHOT) || name.starts_with(TO_SHOT)
}

/// How many checked programs `check` remembers.
const CHECKED: usize = 64;

/// Whether `code` draws a place with depth (`fn solid`), which a camera looks into.
pub fn is_place(code: &str) -> bool {
    // The word itself is looked for first: most programs have no such place.
    code.contains("solid") && check(code).is_ok_and(|header| header.world)
}

/// Compiles `code` and gives its declarations. The answer for the last 64 good programs is kept,
/// so checking a whole document again costs nothing.
pub fn check(code: &str) -> Result<Arc<Header>, ProgramError> {
    static GOOD: Mutex<VecDeque<(String, Arc<Header>)>> = Mutex::new(VecDeque::new());
    let good = || GOOD.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, header)) = good().iter().find(|(known, _)| known == code) {
        return Ok(header.clone());
    }
    let header = Arc::new(compile(code)?.header);
    let mut kept = good();
    if kept.len() >= CHECKED {
        kept.pop_front();
    }
    kept.push_back((code.to_string(), header.clone()));
    Ok(header)
}

#[cfg(test)]
mod tests;
