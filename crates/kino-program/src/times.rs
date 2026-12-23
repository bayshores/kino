//! The pictures a program reads at other moments (`before`, `after` and their named forms), and
//! how they share one stack of kept frames.

use crate::{MAX_INPUTS, ProgramError};

/// How many frames one program keeps, over all pictures and both directions.
pub const MAX_KEPT: u32 = 192;
/// Whose frames a stack holds: this layer's (or the arriving shot's), each input's, and the
/// leaving shot's.
pub const TIME_SOURCES: usize = MAX_INPUTS + 2;
/// The leaving shot of a transition among those.
pub const LEAVING: usize = MAX_INPUTS + 1;

/// Which pictures are read at other moments: bit 0 this layer, then each input, then the leaving
/// shot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Times {
    pub back: u32,
    pub ahead: u32,
    /// The program asks a shot by name for its other moments, so the shots hold their edge frames.
    pub shots: bool,
}

/// One picture's part of the stack: its first place, and how many frames it goes around.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Ring {
    pub first: u32,
    pub slots: u32,
}

impl Ring {
    /// Where the frame of this clock beat is kept. A later frame keeps its place when it has
    /// become an earlier one.
    pub fn slot(&self, beat: i64) -> usize {
        let slots = i64::from(self.slots.max(1));
        self.first as usize + beat.rem_euclid(slots) as usize
    }
}

impl Times {
    pub fn reads_back(&self, source: usize) -> bool {
        self.back & (1 << source) != 0
    }

    pub fn reads_ahead(&self, source: usize) -> bool {
        self.ahead & (1 << source) != 0
    }

    /// How the pictures share the stack when each keeps `history` frames a direction.
    pub fn rings(&self, history: u32) -> [Ring; TIME_SOURCES] {
        let mut first = 0;
        std::array::from_fn(|source| {
            let ways = u32::from(self.reads_back(source)) + u32::from(self.reads_ahead(source));
            let slots = ways * history;
            first += slots;
            Ring {
                first: first - slots,
                slots,
            }
        })
    }

    /// How many frames that is.
    pub fn kept(&self, history: u32) -> u32 {
        (self.back.count_ones() + self.ahead.count_ones()) * history
    }

    pub(crate) fn check(&self, history: u32) -> Result<(), ProgramError> {
        let ways = self.kept(1);
        let kept = self.kept(history);
        if kept <= MAX_KEPT {
            return Ok(());
        }
        Err(ProgramError::new(format!(
            "{ways} readers of other moments (each picture's `before` and `after` count apart) times history {history} keep {kept} frames (at most {MAX_KEPT}): use `//! history {} every <longer>`, or read fewer of them",
            MAX_KEPT / ways
        )))
    }
}
