use super::{Clock, EngineError, Stamp};

/// Engine time. The monotonic clock alone moves the tick, so a corrected wall clock
/// neither stops an engine nor shifts a deadline. UTC only bridges restarts.
pub(super) struct Timeline {
    origin: u64,
    offset: u64,
    now: Stamp,
}

impl Timeline {
    pub(super) const fn new() -> Self {
        Self {
            origin: 0,
            offset: 0,
            now: Stamp::ORIGIN,
        }
    }

    pub(super) const fn now(&self) -> Stamp {
        self.now
    }

    pub(super) fn advance(&mut self, now: Clock) -> Result<Stamp, EngineError> {
        let tick = now
            .elapsed_seconds
            .checked_sub(self.origin)
            .and_then(|t| self.offset.checked_add(t))
            .filter(|tick| *tick >= self.now.tick && now.unix_seconds >= 0)
            .ok_or(EngineError::Clock)?;
        self.now.tick = tick;
        self.now.at = now.unix_seconds;
        Ok(self.now)
    }

    /// Begin the next run after the stored one. Also returns the seconds spent switched
    /// off, zero if the wall clock is now behind the stored one.
    pub(super) fn resume(saved: Stamp, now: Clock) -> Result<(Self, u64), EngineError> {
        if saved.at < 0 || saved.run == 0 {
            return Err(EngineError::Checkpoint);
        }
        let downtime = u64::try_from(now.unix_seconds.saturating_sub(saved.at)).unwrap_or(0);
        let offset = saved.tick.checked_add(downtime).ok_or(EngineError::Clock)?;
        let mut timeline = Self {
            origin: now.elapsed_seconds,
            offset,
            now: Stamp {
                at: saved.at,
                run: saved.run.checked_add(1).ok_or(EngineError::Checkpoint)?,
                tick: offset,
            },
        };
        timeline.advance(now)?;
        Ok((timeline, downtime))
    }
}
