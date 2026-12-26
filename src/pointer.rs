//! Bounded cursor over an index range — the Rust analogue of .NET's
//! `InteractivePointer` (the internal cursor type behind the stream
//! contexts). Moves that would leave the range fail and leave the cursor
//! untouched.

use crate::errors::*;

/// A cursor confined to `[start, stop]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InteractivePointer {
    cur: i64,
    start_bound: i64,
    stop_bound: i64,
}

impl InteractivePointer {
    /// A pointer at `start` confined to `[start, stop]`.
    pub fn new(start: i64, stop: i64) -> InteractivePointer {
        InteractivePointer { cur: start, start_bound: start, stop_bound: stop }
    }

    /// Current position.
    pub fn current(&self) -> i64 {
        self.cur
    }

    /// Start (lower) boundary.
    pub fn start(&self) -> i64 {
        self.start_bound
    }

    /// Stop (upper) boundary.
    pub fn stop(&self) -> i64 {
        self.stop_bound
    }

    fn projected(&mut self, value: i64, absolute: bool) -> Result<()> {
        let projected = if absolute { value } else { self.cur + value };
        if projected < self.start_bound || projected > self.stop_bound {
            return Err(ScribeError::PointerOverflow(format!(
                "Value of {} has to be contained within the range of {}..{}.",
                self.cur, self.start_bound, self.stop_bound
            )));
        }
        self.cur = projected;
        Ok(())
    }

    /// Moves by +1.
    pub fn advance(&mut self) -> Result<()> {
        self.projected(1, false)
    }

    /// Moves by −1.
    pub fn regress(&mut self) -> Result<()> {
        self.projected(-1, false)
    }

    /// Moves by a signed offset.
    pub fn set_offset(&mut self, offset: i64) -> Result<()> {
        self.projected(offset, false)
    }

    /// Sets the absolute position.
    pub fn set_position(&mut self, position: i64) -> Result<()> {
        self.projected(position, true)
    }

    fn validate_boundaries(&self, start: i64, stop: i64) -> Result<()> {
        if self.cur < start || stop < self.cur {
            return Err(ScribeError::PointerOverflow(format!(
                "Setting boundaries to range of {start}..{stop} will cause the value of {} to overflow.",
                self.cur
            )));
        }
        Ok(())
    }

    /// Changes both boundaries; the current position must stay inside.
    pub fn set_boundaries(&mut self, start: i64, stop: i64) -> Result<()> {
        self.validate_boundaries(start, stop)?;
        self.start_bound = start;
        self.stop_bound = stop;
        Ok(())
    }

    /// Changes the start boundary.
    pub fn set_start_boundary(&mut self, start: i64) -> Result<()> {
        self.validate_boundaries(start, self.stop_bound)?;
        self.start_bound = start;
        Ok(())
    }

    /// Changes the stop boundary.
    pub fn set_stop_boundary(&mut self, stop: i64) -> Result<()> {
        self.validate_boundaries(self.start_bound, stop)?;
        self.stop_bound = stop;
        Ok(())
    }
}
