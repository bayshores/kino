//! GPU programs: small WGSL sources an agent writes, that draw on a layer's own pixels.
//!
//! A program is one text. Its functions decide what it is:
//! `paint(uv)` colors pixels, `step(uv)` carries a state from frame to frame, `scatter(dot)` breaks
//! the layer into dots, `bend(uv)` folds it as a 3D surface. Lines that start with `//!` declare
//! its settings. This crate reads, checks and assembles that text; `kino-render-gpu` runs it.

mod assemble;
mod guard;
mod header;

pub use assemble::{MAX_LOOP_TURNS, Program, binding, compile};
pub use header::{Header, Input, Param, ParamKind, read_header};

/// The longest program text kept in a document.
pub const MAX_CODE: usize = 24_000;
/// How many settings one program declares.
pub const MAX_PARAMS: usize = 32;
/// How many other layers one program reads.
pub const MAX_INPUTS: usize = 4;
/// How many earlier frames `before()` reaches.
pub const MAX_HISTORY: u32 = 48;
/// How many dots one program scatters.
pub const MAX_DOTS: u32 = 1_000_000;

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

#[cfg(test)]
mod tests;
