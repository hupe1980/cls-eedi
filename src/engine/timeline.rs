use super::{Clock, EngineError};

/// Engine time in seconds. The monotonic clock alone moves it, so a corrected wall
/// clock neither stops an engine nor shifts a deadline. UTC only bridges restarts.
#[derive(Default)]
pub(super) struct Timeline {
    origin: u64,
    offset: u64,
    pub(super) tick: u64,
    pub(super) utc: i64,
}

impl Timeline {
    pub(super) fn advance(&mut self, now: Clock) -> Result<u64, EngineError> {
        let tick = now
            .elapsed_seconds
            .checked_sub(self.origin)
            .and_then(|t| self.offset.checked_add(t))
            .filter(|tick| *tick >= self.tick && now.unix_seconds >= 0)
            .ok_or(EngineError::Clock)?;
        self.tick = tick;
        self.utc = now.unix_seconds;
        Ok(tick)
    }

    /// Continue a stored timeline. Also returns the seconds spent switched off, zero if
    /// the wall clock is now behind the stored one.
    pub(super) fn resume(tick: u64, utc: i64, now: Clock) -> Result<(Self, u64), EngineError> {
        if utc < 0 {
            return Err(EngineError::Checkpoint);
        }
        let downtime = u64::try_from(now.unix_seconds.saturating_sub(utc)).unwrap_or(0);
        let offset = tick.checked_add(downtime).ok_or(EngineError::Clock)?;
        let mut timeline = Self {
            origin: now.elapsed_seconds,
            offset,
            tick: offset,
            utc,
        };
        timeline.advance(now)?;
        Ok((timeline, downtime))
    }
}
